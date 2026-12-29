use std::io;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClipboardSnapshot {
    pub plain_text: Option<String>,
    pub html_fragment: Option<String>,
}

const HEADER_TEMPLATE: &str = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
const HTML_PREFIX: &str = "<html>\r\n<body>\r\n<!--StartFragment-->";
const HTML_SUFFIX: &str = "<!--EndFragment-->\r\n</body>\r\n</html>";

/// Encodes an HTML fragment into the Windows `CF_HTML` UTF-8 byte format with
/// exact 10-digit zero-padded byte offsets.
pub fn format_cf_html(html_fragment: &str) -> Vec<u8> {
    let start_html = HEADER_TEMPLATE.len();
    let start_fragment = start_html + HTML_PREFIX.len();
    let end_fragment = start_fragment + html_fragment.len();
    let end_html = end_fragment + HTML_SUFFIX.len();

    let header = format!(
        "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_fragment:010}\r\nEndFragment:{end_fragment:010}\r\n"
    );
    debug_assert_eq!(header.len(), HEADER_TEMPLATE.len());

    let mut out = Vec::with_capacity(end_html + 1);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(HTML_PREFIX.as_bytes());
    out.extend_from_slice(html_fragment.as_bytes());
    out.extend_from_slice(HTML_SUFFIX.as_bytes());
    out
}

/// Extracts the HTML fragment from a Windows `CF_HTML` UTF-8 payload.
pub fn parse_cf_html(bytes: &[u8]) -> Option<String> {
    let trimmed = match bytes.iter().position(|&b| b == 0) {
        Some(pos) => &bytes[..pos],
        None => bytes,
    };
    let text = std::str::from_utf8(trimmed).ok()?;

    let mut start_fragment: Option<usize> = None;
    let mut end_fragment: Option<usize> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("StartFragment:") {
            start_fragment = rest.trim().parse::<usize>().ok();
        } else if let Some(rest) = line.strip_prefix("EndFragment:") {
            end_fragment = rest.trim().parse::<usize>().ok();
        }
        if start_fragment.is_some() && end_fragment.is_some() {
            break;
        }
    }

    if let (Some(start), Some(end)) = (start_fragment, end_fragment)
        && start <= end
        && end <= trimmed.len()
        && let Ok(fragment) = std::str::from_utf8(&trimmed[start..end])
    {
        return Some(fragment.to_string());
    }

    // Fallback: look for <!--StartFragment--> ... <!--EndFragment--> markers.
    let start_marker = "<!--StartFragment-->";
    let end_marker = "<!--EndFragment-->";
    let s = text.find(start_marker)? + start_marker.len();
    let e = text[s..].find(end_marker)? + s;
    Some(text[s..e].to_string())
}

#[cfg(windows)]
mod win_guards {
    use std::ffi::c_void;
    use std::io;
    use std::ptr;
    use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    /// RAII token proving the Win32 clipboard is open on this thread.
    pub(super) struct ClipboardGuard;

    impl ClipboardGuard {
        pub(super) fn open() -> io::Result<Self> {
            // SAFETY: Null HWND associates the open clipboard with the current task.
            if unsafe { OpenClipboard(ptr::null_mut()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self)
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Paired 1:1 with a successful `OpenClipboard` on this thread.
            unsafe {
                CloseClipboard();
            }
        }
    }

    /// Owns a movable `HGLOBAL` until ownership transfers to Windows via `SetClipboardData`.
    pub(super) struct GlobalMemGuard {
        handle: HGLOBAL,
    }

    impl GlobalMemGuard {
        pub(super) fn alloc_moveable(len: usize) -> io::Result<Self> {
            if len == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "clipboard payload must be non-empty",
                ));
            }
            // SAFETY: `len > 0`; `GlobalAlloc` returns either null or a freshly owned movable HGLOBAL.
            let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, len) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle })
        }

        pub(super) fn handle(&self) -> HGLOBAL {
            self.handle
        }

        /// Disarms the guard after `SetClipboardData` takes ownership of the handle.
        pub(super) fn transfer_to_system(self) {
            std::mem::forget(self);
        }
    }

    impl Drop for GlobalMemGuard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` was allocated by `GlobalAlloc` and not transferred to Windows.
            unsafe {
                GlobalFree(self.handle);
            }
        }
    }

    /// RAII guard for a `GlobalLock` / `GlobalUnlock` pair on a valid `HGLOBAL`.
    pub(super) struct GlobalLockGuard {
        handle: HGLOBAL,
        ptr: *mut c_void,
    }

    impl GlobalLockGuard {
        /// # Safety
        /// `handle` must be a valid movable `HGLOBAL` that outlives the returned guard.
        pub(super) unsafe fn lock(handle: HGLOBAL) -> Option<Self> {
            // SAFETY: Caller guarantees `handle` is a valid movable `HGLOBAL`.
            let ptr = unsafe { GlobalLock(handle) };
            if ptr.is_null() {
                return None;
            }
            Some(Self { handle, ptr })
        }

        pub(super) fn as_ptr(&self) -> *mut c_void {
            self.ptr
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: Paired 1:1 with a successful `GlobalLock(self.handle)`.
            unsafe {
                GlobalUnlock(self.handle);
            }
        }
    }
}

#[cfg(windows)]
pub fn write_clipboard_text_and_html(
    plain_text: &str,
    html_fragment: Option<&str>,
) -> io::Result<()> {
    use std::ptr;
    use win_guards::{ClipboardGuard, GlobalLockGuard, GlobalMemGuard};
    use windows_sys::Win32::System::DataExchange::{
        EmptyClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    fn set_global_bytes(_clipboard: &ClipboardGuard, format: u32, data: &[u8]) -> io::Result<()> {
        let mem = GlobalMemGuard::alloc_moveable(data.len())?;
        {
            // SAFETY: `mem.handle()` is a valid movable HGLOBAL owned by `mem`.
            let lock = unsafe { GlobalLockGuard::lock(mem.handle()) }
                .ok_or_else(io::Error::last_os_error)?;
            // SAFETY: `lock.as_ptr()` points to `data.len()` writable bytes in a newly
            // allocated heap block that cannot overlap `data`.
            unsafe {
                ptr::copy_nonoverlapping(data.as_ptr(), lock.as_ptr().cast::<u8>(), data.len());
            }
        }
        // SAFETY: `_clipboard` proves the clipboard is open and `mem.handle()` is unlocked.
        // Ownership transfers to Windows only when `SetClipboardData` returns non-null.
        if unsafe { SetClipboardData(format, mem.handle()) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        mem.transfer_to_system();
        Ok(())
    }

    let clipboard = ClipboardGuard::open()?;
    // SAFETY: `clipboard` proves the clipboard is open on this thread.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(io::Error::last_os_error());
    }

    let utf16_bytes: Vec<u8> = plain_text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    set_global_bytes(&clipboard, u32::from(CF_UNICODETEXT), &utf16_bytes)?;

    if let Some(html) = html_fragment {
        let format_name: Vec<u16> = "HTML Format\0".encode_utf16().collect();
        // SAFETY: `format_name` is a NUL-terminated UTF-16 string.
        let cf_html = unsafe { RegisterClipboardFormatW(format_name.as_ptr()) };
        if cf_html == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut payload = format_cf_html(html);
        payload.push(0);
        set_global_bytes(&clipboard, cf_html, &payload)?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn read_clipboard_text_and_html() -> io::Result<ClipboardSnapshot> {
    use win_guards::{ClipboardGuard, GlobalLockGuard};
    use windows_sys::Win32::System::DataExchange::{
        GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::GlobalSize;
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    fn read_format_bytes(_clipboard: &ClipboardGuard, format: u32) -> Option<Vec<u8>> {
        // SAFETY: `_clipboard` proves the clipboard is open; querying availability and
        // fetching an HGLOBAL-backed format returns a system-owned handle valid until CloseClipboard.
        let hmem = unsafe {
            if IsClipboardFormatAvailable(format) == 0 {
                return None;
            }
            GetClipboardData(format)
        };
        if hmem.is_null() {
            return None;
        }
        // SAFETY: `hmem` is a non-null clipboard HGLOBAL valid while `_clipboard` is alive.
        let size = unsafe { GlobalSize(hmem) };
        if size == 0 || size > isize::MAX as usize {
            return None;
        }
        let mut out = Vec::new();
        out.try_reserve_exact(size).ok()?;
        // SAFETY: `hmem` is a valid system-owned HGLOBAL that outlives `lock`.
        let lock = unsafe { GlobalLockGuard::lock(hmem) }?;
        // SAFETY: `lock.as_ptr()` points to at least `size` readable bytes while locked.
        let slice = unsafe { std::slice::from_raw_parts(lock.as_ptr().cast::<u8>(), size) };
        out.extend_from_slice(slice);
        Some(out)
    }

    let clipboard = ClipboardGuard::open()?;
    let plain_text = read_format_bytes(&clipboard, u32::from(CF_UNICODETEXT)).map(|bytes| {
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&v| v != 0)
            .collect();
        String::from_utf16_lossy(&u16s)
    });

    let format_name: Vec<u16> = "HTML Format\0".encode_utf16().collect();
    // SAFETY: `format_name` is a NUL-terminated UTF-16 string.
    let cf_html = unsafe { RegisterClipboardFormatW(format_name.as_ptr()) };
    let html_fragment = if cf_html != 0 {
        read_format_bytes(&clipboard, cf_html).and_then(|bytes| parse_cf_html(&bytes))
    } else {
        None
    };

    Ok(ClipboardSnapshot {
        plain_text,
        html_fragment,
    })
}

#[cfg(not(windows))]
pub fn write_clipboard_text_and_html(
    _plain_text: &str,
    _html_fragment: Option<&str>,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "CF_HTML clipboard bridge is only implemented on Windows",
    ))
}

#[cfg(not(windows))]
pub fn read_clipboard_text_and_html() -> io::Result<ClipboardSnapshot> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "CF_HTML clipboard bridge is only implemented on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_html_roundtrip_handles_cjk_utf8_byte_offsets() {
        let fragment = "<p><strong>中文测试</strong> 与 <em>Papyrus</em></p>";
        let encoded = format_cf_html(fragment);
        let decoded = parse_cf_html(&encoded).expect("valid CF_HTML");
        assert_eq!(decoded, fragment);
    }

    #[cfg(windows)]
    #[test]
    fn win32_clipboard_roundtrips_plain_and_html_atomically() {
        let plain = "Papyrus 剪贴板 PoC";
        let html = "<p><strong>Papyrus</strong> 剪贴板 PoC</p>";
        write_clipboard_text_and_html(plain, Some(html)).expect("write clipboard");
        let snap = read_clipboard_text_and_html().expect("read clipboard");
        assert_eq!(snap.plain_text.as_deref(), Some(plain));
        assert_eq!(snap.html_fragment.as_deref(), Some(html));
    }
}
