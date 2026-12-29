//! Bounded HTTP/HTTPS image fetcher backed by Windows native WinHTTP.
//! Respects Windows system proxy settings, system root certificates, TLS 1.2/1.3,
//! strict timeouts, and a hard byte cap.

use std::io;

/// Fetches up to `max_bytes` from an `http://` or `https://` URL.
/// Rejects non-HTTP(S) schemes and non-2xx HTTP status codes.
pub fn fetch_url_bytes(url: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        || trimmed.contains('\0')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only http:// and https:// image URLs are supported",
        ));
    }
    if max_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "max_bytes must be positive",
        ));
    }
    fetch_impl(trimmed, max_bytes)
}

#[cfg(windows)]
fn shared_winhttp_session() -> io::Result<*mut std::ffi::c_void> {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
        WINHTTP_OPTION_MAX_CONNS_PER_SERVER, WINHTTP_PROTOCOL_FLAG_HTTP2, WinHttpOpen,
        WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::PCWSTR;

    struct SharedSession(*mut c_void);
    // SAFETY: Microsoft WinHTTP documents that a session HINTERNET from WinHttpOpen is
    // thread-safe across threads and remains valid for the lifetime of the process.
    unsafe impl Send for SharedSession {}
    // SAFETY: Concurrent `WinHttpConnect` calls sharing one WinHTTP session handle are
    // documented as thread-safe; the handle is never closed while the static is live.
    unsafe impl Sync for SharedSession {}

    static SESSION: OnceLock<Result<SharedSession, String>> = OnceLock::new();
    let res = SESSION.get_or_init(|| {
        let agent: Vec<u16> = "Papyrus/0.1\0".encode_utf16().collect();
        // SAFETY: `agent` is NUL-terminated UTF-16; proxy strings are null for automatic proxy.
        let session_raw = unsafe {
            WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if session_raw.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        // SAFETY: valid session handle with bounded millisecond timeouts.
        let _ = unsafe { WinHttpSetTimeouts(session_raw, 4_000, 6_000, 6_000, 15_000) };

        // Enable HTTP/2 multiplexing so multiple images from the same CDN share one TLS connection.
        let http2_flag: u32 = WINHTTP_PROTOCOL_FLAG_HTTP2;
        // SAFETY: valid session handle and properly sized native-endian u32 byte slice.
        let _ = unsafe {
            WinHttpSetOption(
                Some(session_raw),
                WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
                Some(&http2_flag.to_ne_bytes()),
            )
        };

        // Allow up to 16 concurrent pooled connections per host for HTTP/1.1 servers.
        let max_conns: u32 = 16;
        // SAFETY: valid session handle and properly sized native-endian u32 byte slice.
        let _ = unsafe {
            WinHttpSetOption(
                Some(session_raw),
                WINHTTP_OPTION_MAX_CONNS_PER_SERVER,
                Some(&max_conns.to_ne_bytes()),
            )
        };
        Ok(SharedSession(session_raw))
    });
    match res {
        Ok(s) => Ok(s.0),
        Err(msg) => Err(io::Error::other(msg.clone())),
    }
}

#[cfg(windows)]
fn fetch_impl(url: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        URL_COMPONENTS, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
        WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest,
    };
    use windows::core::PCWSTR;

    struct WinHttpHandle(*mut c_void);
    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: handle was returned by a successful WinHttp* call and is owned exclusively.
                let _ = unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    let wide_url: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = vec![0u16; 512];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 2048];
    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: windows::core::PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: windows::core::PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: windows::core::PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };

    // SAFETY: `wide_url` and mutable buffers in `comps` remain valid for the duration of the call.
    unsafe { WinHttpCrackUrl(&wide_url, 0, &mut comps) }
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid URL: {e}")))?;

    let host_len = comps.dwHostNameLength as usize;
    if host_len == 0 || host_len >= host_buf.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "URL missing host",
        ));
    }
    host_buf[host_len] = 0;

    let path_len = (comps.dwUrlPathLength as usize).min(path_buf.len().saturating_sub(1));
    let extra_len = (comps.dwExtraInfoLength as usize).min(extra_buf.len().saturating_sub(1));
    let mut full_path = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        full_path.push(b'/' as u16);
    } else {
        full_path.extend_from_slice(&path_buf[..path_len]);
    }
    full_path.extend_from_slice(&extra_buf[..extra_len]);
    full_path.push(0);

    let session = shared_winhttp_session()?;

    // SAFETY: valid shared session handle and NUL-terminated host string.
    let connect_raw = unsafe { WinHttpConnect(session, PCWSTR(host_buf.as_ptr()), comps.nPort, 0) };
    if connect_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // Declared before `request` so reverse-order drops close the child request handle
    // before its parent connection handle, as required by WinHTTP.
    let connect = WinHttpHandle(connect_raw);

    let verb: Vec<u16> = "GET\0".encode_utf16().collect();
    let flags = if url.starts_with("https://") {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    // SAFETY: valid connection handle and NUL-terminated verb & path.
    let req_raw = unsafe {
        WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb.as_ptr()),
            PCWSTR(full_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let request = WinHttpHandle(req_raw);

    let headers: Vec<u16> = "Accept: image/*, */*;q=0.8\r\n".encode_utf16().collect();
    // SAFETY: valid request handle; `headers` slice is valid for the duration of the call.
    unsafe { WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0) }
        .map_err(|e| io::Error::other(format!("HTTP send failed: {e}")))?;

    // SAFETY: valid request handle after successful send.
    unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }
        .map_err(|e| io::Error::other(format!("HTTP response failed: {e}")))?;

    let mut status_code: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    // SAFETY: valid request handle and properly sized `u32` buffer for `WINHTTP_QUERY_FLAG_NUMBER`.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
    }
    .map_err(|e| io::Error::other(format!("HTTP status query failed: {e}")))?;

    if !(200..300).contains(&status_code) {
        return Err(io::Error::other(format!("HTTP status {status_code}")));
    }

    let mut out = Vec::new();
    let mut chunk = vec![0u8; 32 * 1024];
    loop {
        let mut available: u32 = 0;
        // SAFETY: valid request handle and writable `u32`.
        unsafe { WinHttpQueryDataAvailable(request.0, &mut available) }
            .map_err(|e| io::Error::other(format!("HTTP read availability failed: {e}")))?;
        if available == 0 {
            break;
        }
        let to_read = (available as usize).min(chunk.len());
        let mut read: u32 = 0;
        // SAFETY: `chunk` has at least `to_read` writable bytes.
        unsafe {
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read as u32,
                &mut read,
            )
        }
        .map_err(|e| io::Error::other(format!("HTTP read failed: {e}")))?;
        if read == 0 {
            break;
        }
        let read = read as usize;
        if out.len().saturating_add(read) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote image exceeds size limit",
            ));
        }
        out.extend_from_slice(&chunk[..read]);
    }

    Ok(out)
}

#[cfg(not(windows))]
fn fetch_impl(_url: &str, _max_bytes: usize) -> io::Result<Vec<u8>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "remote image fetching is only implemented on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_http_schemes_and_zero_limit() {
        assert_eq!(
            fetch_url_bytes("file:///C:/Windows/win.ini", 1024)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            fetch_url_bytes("javascript:alert(1)", 1024)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            fetch_url_bytes("https://example.com/a.png", 0)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            fetch_url_bytes("https://example.com/a\0.png", 1024)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
