//! Windows local single-instance coordination over session-local Mutex and Named Pipe.

use std::path::PathBuf;

#[cfg(any(windows, test))]
const REQ_MAGIC: &[u8; 4] = b"PYRS";
#[cfg(any(windows, test))]
const ACK_MAGIC: &[u8; 4] = b"PYOK";
#[cfg(any(windows, test))]
const PROTOCOL_VERSION: u8 = 1;
#[cfg(any(windows, test))]
const FLAG_NEW_WINDOW: u8 = 1 << 0;
#[cfg(any(windows, test))]
const REQ_HEADER_LEN: usize = 10;
#[cfg(any(windows, test))]
const ACK_FRAME_LEN: usize = 9;
#[cfg(any(windows, test))]
const MAX_PATH_COUNT: usize = 256;
#[cfg(any(windows, test))]
const MAX_PAYLOAD_BYTES: usize = 256 * 1024;
#[cfg(windows)]
const MAX_SCOPE_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub new_window: bool,
    pub paths: Vec<PathBuf>,
}

pub enum SingleInstanceOutcome {
    Primary(SingleInstanceServer),
    ForwardedToPrimary,
    FallbackStandalone(String),
}

impl std::fmt::Debug for SingleInstanceOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Primary(_) => f.write_str("SingleInstanceOutcome::Primary(..)"),
            Self::ForwardedToPrimary => f.write_str("SingleInstanceOutcome::ForwardedToPrimary"),
            Self::FallbackStandalone(reason) => f
                .debug_tuple("SingleInstanceOutcome::FallbackStandalone")
                .field(reason)
                .finish(),
        }
    }
}

#[cfg(windows)]
fn sanitize_scope_id(scope_id: &str) -> String {
    let sanitized: String = scope_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(MAX_SCOPE_LEN)
        .collect();
    if sanitized.is_empty() {
        "default".to_owned()
    } else {
        sanitized
    }
}

#[cfg(any(windows, test))]
fn encode_request(request: &LaunchRequest) -> Result<Vec<u8>, String> {
    if request.paths.len() > MAX_PATH_COUNT {
        return Err(format!(
            "too many launch paths: {} (max {MAX_PATH_COUNT})",
            request.paths.len()
        ));
    }

    let mut total_len = REQ_HEADER_LEN;
    let mut encoded_paths = Vec::with_capacity(request.paths.len());
    for path in &request.paths {
        let s = path
            .to_str()
            .ok_or_else(|| "launch path is not valid UTF-8".to_owned())?;
        if s.is_empty() {
            return Err("launch path must not be empty".to_owned());
        }
        if s.contains('\0') {
            return Err("launch path contains NUL byte".to_owned());
        }
        let bytes = s.as_bytes();
        let entry_len = 4usize
            .checked_add(bytes.len())
            .ok_or_else(|| "launch payload size overflow".to_owned())?;
        total_len = total_len
            .checked_add(entry_len)
            .ok_or_else(|| "launch payload size overflow".to_owned())?;
        if total_len > MAX_PAYLOAD_BYTES {
            return Err(format!(
                "launch payload exceeds limit of {MAX_PAYLOAD_BYTES} bytes"
            ));
        }
        encoded_paths.push(bytes);
    }

    let mut buf = Vec::with_capacity(total_len);
    buf.extend_from_slice(REQ_MAGIC);
    buf.push(PROTOCOL_VERSION);
    buf.push(if request.new_window {
        FLAG_NEW_WINDOW
    } else {
        0
    });
    buf.extend_from_slice(&(encoded_paths.len() as u32).to_le_bytes());
    for bytes in encoded_paths {
        buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(bytes);
    }
    Ok(buf)
}

#[cfg(any(windows, test))]
fn decode_request(buf: &[u8]) -> Result<LaunchRequest, String> {
    if buf.len() < REQ_HEADER_LEN {
        return Err("request frame truncated before header".to_owned());
    }
    if buf.len() > MAX_PAYLOAD_BYTES {
        return Err(format!(
            "request frame exceeds limit of {MAX_PAYLOAD_BYTES} bytes"
        ));
    }
    if &buf[0..4] != REQ_MAGIC {
        return Err("invalid request magic".to_owned());
    }
    if buf[4] != PROTOCOL_VERSION {
        return Err(format!("unsupported request version: {}", buf[4]));
    }
    let flags = buf[5];
    if (flags & !FLAG_NEW_WINDOW) != 0 {
        return Err(format!("unsupported request flags: {flags:#x}"));
    }
    let new_window = (flags & FLAG_NEW_WINDOW) != 0;
    let path_count = u32::from_le_bytes([buf[6], buf[7], buf[8], buf[9]]) as usize;
    if path_count > MAX_PATH_COUNT {
        return Err(format!(
            "path count {path_count} exceeds max {MAX_PATH_COUNT}"
        ));
    }

    let mut offset = REQ_HEADER_LEN;
    let mut paths = Vec::with_capacity(path_count);
    for _ in 0..path_count {
        let len_end = offset
            .checked_add(4)
            .ok_or_else(|| "request frame offset overflow".to_owned())?;
        if len_end > buf.len() {
            return Err("request frame truncated in path length".to_owned());
        }
        let byte_len = u32::from_le_bytes([
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ]) as usize;
        offset = len_end;
        if byte_len == 0 {
            return Err("request frame contains empty path".to_owned());
        }
        let path_end = offset
            .checked_add(byte_len)
            .ok_or_else(|| "request frame path length overflow".to_owned())?;
        if path_end > buf.len() {
            return Err("request frame truncated in path payload".to_owned());
        }
        let s = std::str::from_utf8(&buf[offset..path_end])
            .map_err(|_| "request frame contains invalid UTF-8 path".to_owned())?;
        if s.contains('\0') {
            return Err("request frame path contains NUL byte".to_owned());
        }
        paths.push(PathBuf::from(s));
        offset = path_end;
    }

    if offset != buf.len() {
        return Err("request frame has trailing bytes".to_owned());
    }

    Ok(LaunchRequest { new_window, paths })
}

#[cfg(any(windows, test))]
fn encode_ack(primary_pid: u32) -> [u8; ACK_FRAME_LEN] {
    let pid = primary_pid.to_le_bytes();
    [
        ACK_MAGIC[0],
        ACK_MAGIC[1],
        ACK_MAGIC[2],
        ACK_MAGIC[3],
        PROTOCOL_VERSION,
        pid[0],
        pid[1],
        pid[2],
        pid[3],
    ]
}

#[cfg(any(windows, test))]
fn decode_ack(buf: &[u8]) -> Result<u32, String> {
    if buf.len() != ACK_FRAME_LEN {
        return Err(format!("invalid ACK length: {}", buf.len()));
    }
    if &buf[0..4] != ACK_MAGIC {
        return Err("invalid ACK magic".to_owned());
    }
    if buf[4] != PROTOCOL_VERSION {
        return Err(format!("unsupported ACK version: {}", buf[4]));
    }
    Ok(u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, HWND,
        INVALID_HANDLE_VALUE, LocalFree, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FlushFileBuffers,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent,
        SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, GetWindowThreadProcessId, IsIconic, SW_RESTORE,
        SetForegroundWindow, ShowWindow,
    };

    const SERVER_IO_TIMEOUT: Duration = Duration::from_millis(1500);
    const CLIENT_RETRY_WINDOW: Duration = Duration::from_millis(2500);
    const PIPE_MAX_INSTANCES: u32 = 8;
    const PIPE_OUT_BUFFER: u32 = 4096;
    const PIPE_IN_BUFFER: u32 = 64 * 1024;
    const PIPE_DEFAULT_TIMEOUT_MS: u32 = 1000;

    struct OwnedHandle(HANDLE);

    // SAFETY: Win32 kernel handles owned exclusively by `OwnedHandle` (Mutex, Event,
    // NamedPipe, Token, File) are process-wide and safe to move across threads.
    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn from_raw(handle: HANDLE) -> Option<Self> {
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(handle))
            }
        }

        fn as_raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an exclusively owned valid Win32 handle.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    struct SyncEvent(OwnedHandle);

    // SAFETY: Win32 manual-reset event handles support concurrent `SetEvent` and
    // `WaitForMultipleObjects` across threads; `CloseHandle` only runs when the
    // final `Arc<SyncEvent>` is dropped.
    unsafe impl Send for SyncEvent {}
    unsafe impl Sync for SyncEvent {}

    impl SyncEvent {
        fn create_manual_reset() -> Option<Self> {
            // SAFETY: Valid parameters for an unnamed, non-signaled manual-reset event.
            let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            OwnedHandle::from_raw(raw).map(Self)
        }

        fn as_raw(&self) -> HANDLE {
            self.0.as_raw()
        }

        fn signal(&self) {
            // SAFETY: `self.0` holds a valid event handle.
            unsafe {
                SetEvent(self.0.as_raw());
            }
        }
    }

    struct LocalAllocGuard(*mut c_void);

    impl Drop for LocalAllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by a Win32 `LocalAlloc`-backed API
                // (`ConvertSidToStringSidW` or `ConvertStringSecurityDescriptorToSecurityDescriptorW`).
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    struct CurrentUserSecurity {
        _sd_guard: Option<LocalAllocGuard>,
        attrs: Option<SECURITY_ATTRIBUTES>,
    }

    impl CurrentUserSecurity {
        fn build() -> Self {
            match build_current_user_sd() {
                Some(sd_guard) => {
                    let attrs = SECURITY_ATTRIBUTES {
                        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                        lpSecurityDescriptor: sd_guard.0,
                        bInheritHandle: 0,
                    };
                    Self {
                        _sd_guard: Some(sd_guard),
                        attrs: Some(attrs),
                    }
                }
                None => Self {
                    _sd_guard: None,
                    attrs: None,
                },
            }
        }

        fn as_ptr(&self) -> *const SECURITY_ATTRIBUTES {
            match &self.attrs {
                Some(attrs) => std::ptr::from_ref(attrs),
                None => std::ptr::null(),
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain([0]).collect()
    }

    fn build_current_user_sd() -> Option<LocalAllocGuard> {
        let mut raw_token: HANDLE = std::ptr::null_mut();
        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle valid for `OpenProcessToken`,
        // and `raw_token` is a writable output pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
            return None;
        }
        let token = OwnedHandle::from_raw(raw_token)?;

        let mut needed: u32 = 0;
        // SAFETY: Querying required buffer size with null output pointer is documented Win32 usage.
        unsafe {
            GetTokenInformation(
                token.as_raw(),
                TokenUser,
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
        }
        if (needed as usize) < std::mem::size_of::<TOKEN_USER>() {
            return None;
        }

        const {
            assert!(std::mem::align_of::<TOKEN_USER>() <= std::mem::align_of::<usize>());
        }
        let mut buf = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: `buf` is `usize`-aligned (>= `TOKEN_USER` alignment) and has at least `needed` bytes.
        if unsafe {
            GetTokenInformation(
                token.as_raw(),
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return None;
        }

        // SAFETY: `GetTokenInformation(TokenUser)` initialized a `TOKEN_USER` at the start of `buf`.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        if sid.is_null() {
            return None;
        }

        let mut sid_str_ptr: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` is a valid SID pointer owned by `buf`, and `sid_str_ptr` receives a
        // `LocalAlloc`-allocated NUL-terminated UTF-16 string.
        if unsafe { ConvertSidToStringSidW(sid, &mut sid_str_ptr) } == 0 || sid_str_ptr.is_null() {
            return None;
        }
        let _sid_guard = LocalAllocGuard(sid_str_ptr.cast());

        // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string.
        let sid_str = unsafe {
            let mut len = 0usize;
            while *sid_str_ptr.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(sid_str_ptr, len))
        };

        let sddl = format!("D:(A;;GA;;;{sid_str})");
        let wide_sddl = to_wide_null(&sddl);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `wide_sddl` is NUL-terminated UTF-16; on success `sd` is `LocalAlloc`-allocated.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        } == 0
            || sd.is_null()
        {
            return None;
        }
        Some(LocalAllocGuard(sd))
    }

    fn create_pipe_instance(
        wide_pipe_name: &[u16],
        security: &CurrentUserSecurity,
        first_instance: bool,
    ) -> Result<OwnedHandle, u32> {
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first_instance {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        // SAFETY: `wide_pipe_name` is NUL-terminated UTF-16 and `security.as_ptr()` is either
        // null or points to a valid `SECURITY_ATTRIBUTES` with a live security descriptor.
        let raw = unsafe {
            CreateNamedPipeW(
                wide_pipe_name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_MAX_INSTANCES,
                PIPE_OUT_BUFFER,
                PIPE_IN_BUFFER,
                PIPE_DEFAULT_TIMEOUT_MS,
                security.as_ptr(),
            )
        };
        OwnedHandle::from_raw(raw).ok_or_else(|| {
            // SAFETY: `GetLastError` is always safe to call after a failed Win32 API.
            unsafe { GetLastError() }
        })
    }

    pub struct SingleInstanceServer {
        stop_event: Arc<SyncEvent>,
        worker: Option<JoinHandle<()>>,
        _mutex: OwnedHandle,
    }

    impl std::fmt::Debug for SingleInstanceServer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SingleInstanceServer")
                .field("running", &self.worker.is_some())
                .finish()
        }
    }

    impl Drop for SingleInstanceServer {
        fn drop(&mut self) {
            self.stop_event.signal();
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            // `_mutex` and `stop_event` drop after `worker` has exited and closed the pipe.
        }
    }

    pub fn acquire_or_forward(
        scope_id: &str,
        request: &LaunchRequest,
        on_request: impl Fn(LaunchRequest) + Send + 'static,
    ) -> SingleInstanceOutcome {
        let safe_scope = sanitize_scope_id(scope_id);
        let mutex_name = format!("Local\\Papyrus-InstLock-{safe_scope}");
        let pipe_name = format!(r"\\.\pipe\Papyrus-InstPipe-{safe_scope}");
        let wide_mutex = to_wide_null(&mutex_name);
        let wide_pipe = to_wide_null(&pipe_name);
        let security = CurrentUserSecurity::build();

        // SAFETY: `wide_mutex` is NUL-terminated UTF-16 and `security.as_ptr()` is valid.
        let (raw_mutex, last_err) = unsafe {
            let h = CreateMutexW(security.as_ptr(), 0, wide_mutex.as_ptr());
            let err = GetLastError();
            (h, err)
        };
        let Some(mutex) = OwnedHandle::from_raw(raw_mutex) else {
            return SingleInstanceOutcome::FallbackStandalone(format!(
                "CreateMutexW failed with Win32 error {last_err}"
            ));
        };

        if last_err == ERROR_ALREADY_EXISTS {
            drop(mutex);
            return forward_to_primary(&wide_pipe, request);
        }

        // Primary instance: synchronously create the first named pipe instance before
        // returning `Primary` so concurrent secondary launches immediately see the pipe.
        let first_pipe = match create_pipe_instance(&wide_pipe, &security, true) {
            Ok(pipe) => pipe,
            Err(_) => {
                drop(mutex);
                return forward_to_primary(&wide_pipe, request);
            }
        };

        let Some(stop_event) = SyncEvent::create_manual_reset().map(Arc::new) else {
            return SingleInstanceOutcome::FallbackStandalone(
                "CreateEventW(stop_event) failed".to_owned(),
            );
        };
        let Some(io_event) = SyncEvent::create_manual_reset() else {
            return SingleInstanceOutcome::FallbackStandalone(
                "CreateEventW(io_event) failed".to_owned(),
            );
        };

        let worker_stop = Arc::clone(&stop_event);
        let spawn_result = std::thread::Builder::new()
            .name("papyrus-single-instance".to_owned())
            .spawn(move || {
                run_server_loop(first_pipe, io_event, worker_stop, on_request);
            });

        match spawn_result {
            Ok(worker) => SingleInstanceOutcome::Primary(SingleInstanceServer {
                stop_event,
                worker: Some(worker),
                _mutex: mutex,
            }),
            Err(err) => SingleInstanceOutcome::FallbackStandalone(format!(
                "failed to spawn single-instance listener thread: {err}"
            )),
        }
    }

    fn is_signaled(event: HANDLE) -> bool {
        // SAFETY: `event` is a valid waitable event handle.
        unsafe { WaitForSingleObject(event, 0) == WAIT_OBJECT_0 }
    }

    fn wait_stop_or_sleep(stop_event: HANDLE, ms: u32) -> bool {
        // SAFETY: `stop_event` is a valid waitable event handle.
        unsafe { WaitForSingleObject(stop_event, ms) == WAIT_OBJECT_0 }
    }

    fn run_server_loop(
        pipe: OwnedHandle,
        io_event: SyncEvent,
        stop_event: Arc<SyncEvent>,
        on_request: impl Fn(LaunchRequest) + Send + 'static,
    ) {
        loop {
            if is_signaled(stop_event.as_raw()) {
                break;
            }
            // SAFETY: `io_event` is a valid manual-reset event handle.
            unsafe {
                ResetEvent(io_event.as_raw());
            }
            let mut overlapped = OVERLAPPED {
                hEvent: io_event.as_raw(),
                ..Default::default()
            };

            // SAFETY: `pipe` is a valid overlapped named pipe and `overlapped` stays pinned
            // on the stack until completion or cancellation completes.
            let connected = unsafe { ConnectNamedPipe(pipe.as_raw(), &mut overlapped) };
            if connected == 0 {
                // SAFETY: `GetLastError` immediately follows the failed `ConnectNamedPipe`.
                let err = unsafe { GetLastError() };
                match err {
                    ERROR_PIPE_CONNECTED => {}
                    ERROR_IO_PENDING => {
                        let handles = [io_event.as_raw(), stop_event.as_raw()];
                        // SAFETY: Both entries in `handles` are valid waitable event handles.
                        let wait =
                            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                        if wait == WAIT_OBJECT_0 {
                            let mut transferred = 0u32;
                            // SAFETY: Overlapped connect completed; retrieve result before reuse.
                            let ok = unsafe {
                                GetOverlappedResult(pipe.as_raw(), &overlapped, &mut transferred, 0)
                            };
                            if ok == 0 {
                                continue;
                            }
                        } else {
                            // `stop_event` signaled or wait error: cancel pending I/O and wait
                            // for the kernel to release `overlapped` before exiting the scope.
                            // SAFETY: `pipe` and `overlapped` are valid; waiting with `bWait = 1`
                            // guarantees the kernel no longer references `overlapped`.
                            unsafe {
                                CancelIoEx(pipe.as_raw(), &overlapped);
                                let mut transferred = 0u32;
                                let _ = GetOverlappedResult(
                                    pipe.as_raw(),
                                    &overlapped,
                                    &mut transferred,
                                    1,
                                );
                            }
                            break;
                        }
                    }
                    _ => {
                        if wait_stop_or_sleep(stop_event.as_raw(), 50) {
                            break;
                        }
                        continue;
                    }
                }
            }

            let deadline = Instant::now() + SERVER_IO_TIMEOUT;
            let request_result = read_request_overlapped(
                pipe.as_raw(),
                io_event.as_raw(),
                stop_event.as_raw(),
                deadline,
            );
            match request_result {
                Ok(req) => {
                    let ack = encode_ack(std::process::id());
                    let _ = write_all_overlapped(
                        pipe.as_raw(),
                        &ack,
                        io_event.as_raw(),
                        stop_event.as_raw(),
                        deadline,
                    );
                    // SAFETY: `pipe` is a valid connected named pipe handle.
                    unsafe {
                        FlushFileBuffers(pipe.as_raw());
                        DisconnectNamedPipe(pipe.as_raw());
                    }
                    on_request(req);
                }
                Err(_) => {
                    // Reject malformed or timed-out client cleanly without panicking.
                    // SAFETY: `pipe` is a valid connected named pipe handle.
                    unsafe {
                        DisconnectNamedPipe(pipe.as_raw());
                    }
                }
            }
        }
    }

    fn read_request_overlapped(
        pipe: HANDLE,
        io_event: HANDLE,
        stop_event: HANDLE,
        deadline: Instant,
    ) -> Result<LaunchRequest, String> {
        let mut header = [0u8; REQ_HEADER_LEN];
        read_exact_overlapped(pipe, &mut header, io_event, stop_event, deadline)?;

        if &header[0..4] != REQ_MAGIC {
            return Err("invalid request magic".to_owned());
        }
        if header[4] != PROTOCOL_VERSION {
            return Err("unsupported request version".to_owned());
        }
        if (header[5] & !FLAG_NEW_WINDOW) != 0 {
            return Err("unsupported request flags".to_owned());
        }
        let path_count = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
        if path_count > MAX_PATH_COUNT {
            return Err("path count exceeds limit".to_owned());
        }

        let mut frame = Vec::with_capacity(REQ_HEADER_LEN + path_count * 64);
        frame.extend_from_slice(&header);

        for _ in 0..path_count {
            let mut len_buf = [0u8; 4];
            read_exact_overlapped(pipe, &mut len_buf, io_event, stop_event, deadline)?;
            let byte_len = u32::from_le_bytes(len_buf) as usize;
            if byte_len == 0 {
                return Err("empty path in request frame".to_owned());
            }
            let next_total = frame
                .len()
                .checked_add(4)
                .and_then(|n| n.checked_add(byte_len))
                .ok_or_else(|| "request payload overflow".to_owned())?;
            if next_total > MAX_PAYLOAD_BYTES {
                return Err("request payload exceeds limit".to_owned());
            }
            frame.extend_from_slice(&len_buf);
            let start = frame.len();
            frame.resize(start + byte_len, 0);
            read_exact_overlapped(pipe, &mut frame[start..], io_event, stop_event, deadline)?;
        }

        decode_request(&frame)
    }

    fn remaining_millis(deadline: Instant) -> u32 {
        deadline
            .checked_duration_since(Instant::now())
            .map(|d| d.as_millis().min(u32::MAX as u128) as u32)
            .unwrap_or(0)
    }

    fn read_exact_overlapped(
        pipe: HANDLE,
        buf: &mut [u8],
        io_event: HANDLE,
        stop_event: HANDLE,
        deadline: Instant,
    ) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < buf.len() {
            let timeout_ms = remaining_millis(deadline);
            if timeout_ms == 0 {
                return Err("pipe read timed out".to_owned());
            }
            // SAFETY: `io_event` is a valid manual-reset event handle.
            unsafe {
                ResetEvent(io_event);
            }
            let mut overlapped = OVERLAPPED {
                hEvent: io_event,
                ..Default::default()
            };
            let chunk = &mut buf[offset..];
            let to_read = chunk.len().min(u32::MAX as usize) as u32;
            let mut bytes_read = 0u32;

            // SAFETY: `pipe` is a valid overlapped handle, `chunk` is writable for `to_read`
            // bytes, and both `chunk` and `overlapped` outlive the I/O (or its cancellation).
            let ok = unsafe {
                ReadFile(
                    pipe,
                    chunk.as_mut_ptr(),
                    to_read,
                    &mut bytes_read,
                    &mut overlapped,
                )
            };
            let transferred = if ok != 0 {
                bytes_read as usize
            } else {
                // SAFETY: `GetLastError` immediately follows the failed `ReadFile`.
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(format!("ReadFile failed: {err}"));
                }
                let handles = [io_event, stop_event];
                // SAFETY: Both event handles are valid waitable handles.
                let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
                if wait == WAIT_OBJECT_0 {
                    let mut n = 0u32;
                    // SAFETY: Overlapped read completed.
                    if unsafe { GetOverlappedResult(pipe, &overlapped, &mut n, 0) } == 0 {
                        // SAFETY: `GetLastError` immediately follows the failed call.
                        return Err(format!("GetOverlappedResult(read) failed: {}", unsafe {
                            GetLastError()
                        }));
                    }
                    n as usize
                } else {
                    // SAFETY: Cancel pending I/O and wait synchronously for the kernel to release
                    // `overlapped` and `chunk` before returning.
                    unsafe {
                        CancelIoEx(pipe, &overlapped);
                        let mut n = 0u32;
                        let _ = GetOverlappedResult(pipe, &overlapped, &mut n, 1);
                    }
                    return Err("pipe read cancelled or timed out".to_owned());
                }
            };
            if transferred == 0 {
                return Err("unexpected EOF while reading pipe".to_owned());
            }
            offset += transferred;
        }
        Ok(())
    }

    fn write_all_overlapped(
        pipe: HANDLE,
        buf: &[u8],
        io_event: HANDLE,
        stop_event: HANDLE,
        deadline: Instant,
    ) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < buf.len() {
            let timeout_ms = remaining_millis(deadline);
            if timeout_ms == 0 {
                return Err("pipe write timed out".to_owned());
            }
            // SAFETY: `io_event` is a valid manual-reset event handle.
            unsafe {
                ResetEvent(io_event);
            }
            let mut overlapped = OVERLAPPED {
                hEvent: io_event,
                ..Default::default()
            };
            let chunk = &buf[offset..];
            let to_write = chunk.len().min(u32::MAX as usize) as u32;
            let mut bytes_written = 0u32;

            // SAFETY: `pipe` is a valid overlapped handle, `chunk` is readable for `to_write`
            // bytes, and both `chunk` and `overlapped` outlive the I/O (or its cancellation).
            let ok = unsafe {
                WriteFile(
                    pipe,
                    chunk.as_ptr(),
                    to_write,
                    &mut bytes_written,
                    &mut overlapped,
                )
            };
            let transferred = if ok != 0 {
                bytes_written as usize
            } else {
                // SAFETY: `GetLastError` immediately follows the failed `WriteFile`.
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return Err(format!("WriteFile failed: {err}"));
                }
                let handles = [io_event, stop_event];
                // SAFETY: Both event handles are valid waitable handles.
                let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
                if wait == WAIT_OBJECT_0 {
                    let mut n = 0u32;
                    // SAFETY: Overlapped write completed.
                    if unsafe { GetOverlappedResult(pipe, &overlapped, &mut n, 0) } == 0 {
                        // SAFETY: `GetLastError` immediately follows the failed call.
                        return Err(format!("GetOverlappedResult(write) failed: {}", unsafe {
                            GetLastError()
                        }));
                    }
                    n as usize
                } else {
                    // SAFETY: Cancel pending I/O and wait synchronously for the kernel to release
                    // `overlapped` and `chunk` before returning.
                    unsafe {
                        CancelIoEx(pipe, &overlapped);
                        let mut n = 0u32;
                        let _ = GetOverlappedResult(pipe, &overlapped, &mut n, 1);
                    }
                    return Err("pipe write cancelled or timed out".to_owned());
                }
            };
            if transferred == 0 {
                return Err("zero bytes written to pipe".to_owned());
            }
            offset += transferred;
        }
        Ok(())
    }

    fn write_all_sync(pipe: HANDLE, buf: &[u8]) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < buf.len() {
            let chunk = &buf[offset..];
            let to_write = chunk.len().min(u32::MAX as usize) as u32;
            let mut written = 0u32;
            // SAFETY: `pipe` is a valid synchronous pipe handle and `chunk` is readable for `to_write` bytes.
            if unsafe {
                WriteFile(
                    pipe,
                    chunk.as_ptr(),
                    to_write,
                    &mut written,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                // SAFETY: `GetLastError` immediately follows the failed `WriteFile`.
                return Err(format!("client WriteFile failed: {}", unsafe {
                    GetLastError()
                }));
            }
            if written == 0 {
                return Err("client WriteFile wrote 0 bytes".to_owned());
            }
            offset += written as usize;
        }
        Ok(())
    }

    fn read_exact_sync(pipe: HANDLE, buf: &mut [u8]) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < buf.len() {
            let chunk = &mut buf[offset..];
            let to_read = chunk.len().min(u32::MAX as usize) as u32;
            let mut read = 0u32;
            // SAFETY: `pipe` is a valid synchronous pipe handle and `chunk` is writable for `to_read` bytes.
            if unsafe {
                ReadFile(
                    pipe,
                    chunk.as_mut_ptr(),
                    to_read,
                    &mut read,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                // SAFETY: `GetLastError` immediately follows the failed `ReadFile`.
                return Err(format!("client ReadFile failed: {}", unsafe {
                    GetLastError()
                }));
            }
            if read == 0 {
                return Err("client ReadFile hit unexpected EOF".to_owned());
            }
            offset += read as usize;
        }
        Ok(())
    }

    fn forward_to_primary(wide_pipe: &[u16], request: &LaunchRequest) -> SingleInstanceOutcome {
        let encoded = match encode_request(request) {
            Ok(bytes) => bytes,
            Err(err) => return SingleInstanceOutcome::FallbackStandalone(err),
        };

        let deadline = Instant::now() + CLIENT_RETRY_WINDOW;
        let pipe = loop {
            // SAFETY: `wide_pipe` is NUL-terminated UTF-16.
            let raw = unsafe {
                CreateFileW(
                    wide_pipe.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if let Some(handle) = OwnedHandle::from_raw(raw) {
                break handle;
            }
            // SAFETY: `GetLastError` immediately follows the failed `CreateFileW`.
            let err = unsafe { GetLastError() };
            let remaining = remaining_millis(deadline);
            if remaining == 0 {
                return SingleInstanceOutcome::FallbackStandalone(format!(
                    "timed out connecting to primary instance pipe (last Win32 error {err})"
                ));
            }
            match err {
                ERROR_PIPE_BUSY => {
                    let wait_ms = remaining.min(200);
                    // SAFETY: `wide_pipe` is NUL-terminated UTF-16.
                    unsafe {
                        WaitNamedPipeW(wide_pipe.as_ptr(), wait_ms);
                    }
                }
                ERROR_FILE_NOT_FOUND => {
                    std::thread::sleep(Duration::from_millis(30.min(u64::from(remaining))));
                }
                _ => {
                    return SingleInstanceOutcome::FallbackStandalone(format!(
                        "CreateFileW(pipe) failed with Win32 error {err}"
                    ));
                }
            }
        };

        if let Err(err) = write_all_sync(pipe.as_raw(), &encoded) {
            return SingleInstanceOutcome::FallbackStandalone(err);
        }

        let mut ack_buf = [0u8; ACK_FRAME_LEN];
        if let Err(err) = read_exact_sync(pipe.as_raw(), &mut ack_buf) {
            return SingleInstanceOutcome::FallbackStandalone(err);
        }

        match decode_ack(&ack_buf) {
            Ok(primary_pid) => {
                // SAFETY: `AllowSetForegroundWindow` takes a process ID and grants foreground
                // activation permission to the existing primary instance.
                unsafe {
                    AllowSetForegroundWindow(primary_pid);
                }
                SingleInstanceOutcome::ForwardedToPrimary
            }
            Err(err) => SingleInstanceOutcome::FallbackStandalone(err),
        }
    }

    pub fn activate_hwnd(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let hwnd_ptr = hwnd as HWND;
        let mut pid = 0u32;
        // SAFETY: `GetWindowThreadProcessId` validates `hwnd_ptr` and writes the owning PID;
        // window activation calls are strictly restricted to windows owned by this process.
        unsafe {
            GetWindowThreadProcessId(hwnd_ptr, &mut pid);
            if pid != std::process::id() {
                return;
            }
            if IsIconic(hwnd_ptr) != 0 {
                ShowWindow(hwnd_ptr, SW_RESTORE);
            }
            BringWindowToTop(hwnd_ptr);
            SetForegroundWindow(hwnd_ptr);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    #[derive(Debug)]
    pub struct SingleInstanceServer;

    pub fn acquire_or_forward(
        _scope_id: &str,
        _request: &LaunchRequest,
        _on_request: impl Fn(LaunchRequest) + Send + 'static,
    ) -> SingleInstanceOutcome {
        SingleInstanceOutcome::Primary(SingleInstanceServer)
    }

    pub fn activate_hwnd(_hwnd: isize) {}
}

pub use imp::{SingleInstanceServer, acquire_or_forward, activate_hwnd};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_preserves_unicode_spaces_and_flags() {
        let req = LaunchRequest {
            new_window: true,
            paths: vec![
                PathBuf::from(r"C:\Users\写作\文档 目录\笔记 01.md"),
                PathBuf::from(r"D:\Projects\Papyrus\README.md"),
            ],
        };
        let encoded = encode_request(&req).unwrap();
        let decoded = decode_request(&encoded).unwrap();
        assert_eq!(decoded, req);

        let empty_req = LaunchRequest {
            new_window: false,
            paths: Vec::new(),
        };
        let encoded_empty = encode_request(&empty_req).unwrap();
        assert_eq!(decode_request(&encoded_empty).unwrap(), empty_req);

        let ack = encode_ack(42_424);
        assert_eq!(decode_ack(&ack).unwrap(), 42_424);
    }

    #[test]
    fn invalid_frames_are_rejected_without_panicking() {
        // Wrong magic.
        let mut bad_magic = encode_request(&LaunchRequest {
            new_window: false,
            paths: vec![PathBuf::from("a.md")],
        })
        .unwrap();
        bad_magic[0] = b'X';
        assert!(decode_request(&bad_magic).is_err());

        // Path count > 256.
        let mut too_many = Vec::new();
        too_many.extend_from_slice(REQ_MAGIC);
        too_many.push(PROTOCOL_VERSION);
        too_many.push(0);
        too_many.extend_from_slice(&((MAX_PATH_COUNT as u32) + 1).to_le_bytes());
        assert!(decode_request(&too_many).is_err());

        let too_many_req = LaunchRequest {
            new_window: false,
            paths: (0..=MAX_PATH_COUNT)
                .map(|i| PathBuf::from(format!("doc_{i}.md")))
                .collect(),
        };
        assert!(encode_request(&too_many_req).is_err());

        // Path containing NUL byte.
        let mut nul_frame = Vec::new();
        nul_frame.extend_from_slice(REQ_MAGIC);
        nul_frame.push(PROTOCOL_VERSION);
        nul_frame.push(0);
        nul_frame.extend_from_slice(&1u32.to_le_bytes());
        let bad_path = b"hello\0world.md";
        nul_frame.extend_from_slice(&(bad_path.len() as u32).to_le_bytes());
        nul_frame.extend_from_slice(bad_path);
        assert!(decode_request(&nul_frame).is_err());

        // Truncated frame.
        let valid = encode_request(&LaunchRequest {
            new_window: true,
            paths: vec![PathBuf::from("中文 笔记.md")],
        })
        .unwrap();
        assert!(decode_request(&valid[..valid.len() - 1]).is_err());
        assert!(decode_request(&valid[..4]).is_err());
    }

    #[cfg(windows)]
    mod windows_tests {
        use super::*;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::mpsc;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        fn unique_scope(tag: &str) -> String {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            format!("test-{tag}-{}-{n}-{ts}", std::process::id())
        }

        #[test]
        fn concurrent_secondary_clients_all_forward_to_primary() {
            let scope = unique_scope("concurrent");
            let (tx, rx) = mpsc::channel::<LaunchRequest>();

            let initial = LaunchRequest {
                new_window: false,
                paths: Vec::new(),
            };
            let primary = match acquire_or_forward(&scope, &initial, move |req| {
                let _ = tx.send(req);
            }) {
                SingleInstanceOutcome::Primary(server) => server,
                other => panic!("expected Primary, got {other:?}"),
            };

            let client_count = 6usize;
            let mut handles = Vec::with_capacity(client_count);
            for i in 0..client_count {
                let scope_clone = scope.clone();
                handles.push(std::thread::spawn(move || {
                    let req = LaunchRequest {
                        new_window: i % 2 == 1,
                        paths: vec![PathBuf::from(format!(r"C:\测试 目录\并发 笔记 {i}.md"))],
                    };
                    let outcome = acquire_or_forward(&scope_clone, &req, |_| {});
                    assert!(
                        matches!(outcome, SingleInstanceOutcome::ForwardedToPrimary),
                        "client {i} expected ForwardedToPrimary, got {outcome:?}"
                    );
                }));
            }

            for handle in handles {
                handle.join().unwrap();
            }

            let mut received = Vec::with_capacity(client_count);
            for _ in 0..client_count {
                received.push(
                    rx.recv_timeout(Duration::from_secs(5))
                        .expect("primary should receive all forwarded requests"),
                );
            }
            assert_eq!(received.len(), client_count);
            for i in 0..client_count {
                let expected = LaunchRequest {
                    new_window: i % 2 == 1,
                    paths: vec![PathBuf::from(format!(r"C:\测试 目录\并发 笔记 {i}.md"))],
                };
                assert!(
                    received.contains(&expected),
                    "missing forwarded request {i}: {expected:?}"
                );
            }

            drop(primary);
        }

        #[test]
        fn distinct_scopes_are_isolated() {
            let scope_a = unique_scope("iso-a");
            let scope_b = unique_scope("iso-b");
            let req = LaunchRequest {
                new_window: false,
                paths: vec![PathBuf::from("doc.md")],
            };

            let primary_a = match acquire_or_forward(&scope_a, &req, |_| {}) {
                SingleInstanceOutcome::Primary(s) => s,
                other => panic!("scope_a expected Primary, got {other:?}"),
            };
            let primary_b = match acquire_or_forward(&scope_b, &req, |_| {}) {
                SingleInstanceOutcome::Primary(s) => s,
                other => panic!("scope_b expected Primary, got {other:?}"),
            };

            drop(primary_b);
            drop(primary_a);
        }

        #[test]
        fn new_instance_becomes_primary_after_previous_drops() {
            let scope = unique_scope("handoff");
            let req = LaunchRequest {
                new_window: false,
                paths: Vec::new(),
            };

            let first = match acquire_or_forward(&scope, &req, |_| {}) {
                SingleInstanceOutcome::Primary(s) => s,
                other => panic!("first expected Primary, got {other:?}"),
            };
            drop(first);

            let (tx, rx) = mpsc::channel::<LaunchRequest>();
            let second = match acquire_or_forward(&scope, &req, move |incoming| {
                let _ = tx.send(incoming);
            }) {
                SingleInstanceOutcome::Primary(s) => s,
                other => panic!("second expected Primary after drop, got {other:?}"),
            };

            let forwarded_req = LaunchRequest {
                new_window: true,
                paths: vec![PathBuf::from(r"D:\交接 测试\新文档.md")],
            };
            let outcome = acquire_or_forward(&scope, &forwarded_req, |_| {});
            assert!(
                matches!(outcome, SingleInstanceOutcome::ForwardedToPrimary),
                "expected ForwardedToPrimary to new primary, got {outcome:?}"
            );
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                forwarded_req
            );

            drop(second);
        }
    }
}
