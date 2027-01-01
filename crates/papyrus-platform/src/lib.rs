pub mod clipboard;
pub mod diagnostics;
pub mod directory_watch;
pub mod http;
pub mod single_instance;
pub mod spellcheck;
pub mod trash;
pub mod window_drag;

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Returns the user's BCP-47 locale tag (e.g. `"zh-CN"` or `"en-US"`).
pub fn system_locale_tag() -> String {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
        }
        // LOCALE_NAME_MAX_LENGTH is 85 UTF-16 code units including terminating NUL.
        let mut buf = [0u16; 85];
        // SAFETY: `buf` is a writable stack buffer of `buf.len()` UTF-16 code units
        // that lives across the Win32 call; the length argument matches its capacity.
        let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if len > 1 {
            let end = (len as usize).saturating_sub(1).min(buf.len());
            return String::from_utf16_lossy(&buf[..end]);
        }
    }
    std::env::var("LANG").unwrap_or_else(|_| "zh-CN".to_string())
}

/// Cancel an active Windows IME composition string belonging to the current
/// process's foreground window (e.g. when switching tabs mid-preedit) so the
/// abandoned preedit never leaks into the next keystroke.
#[cfg(windows)]
pub fn cancel_active_ime_composition() {
    use std::ffi::c_void;
    const NI_COMPOSITIONSTR: u32 = 0x0015;
    const CPS_CANCEL: u32 = 0x0004;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    }
    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmGetContext(hwnd: *mut c_void) -> *mut c_void;
        fn ImmNotifyIME(himc: *mut c_void, dw_action: u32, dw_index: u32, dw_value: u32) -> i32;
        fn ImmReleaseContext(hwnd: *mut c_void, himc: *mut c_void) -> i32;
    }

    // SAFETY: Standard Win32 IMM32 cancellation restricted to a foreground HWND owned by this process.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != std::process::id() {
            return;
        }
        let himc = ImmGetContext(hwnd);
        if !himc.is_null() {
            ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
            ImmReleaseContext(hwnd, himc);
        }
    }
}

#[cfg(not(windows))]
pub fn cancel_active_ime_composition() {}

/// Sync the native Windows 10/11 titlebar chrome (light vs dark) with the
/// active Papyrus theme for top-level windows belonging to this process.
#[cfg(windows)]
pub fn sync_window_dark_titlebar(is_dark: bool) {
    use std::ffi::c_void;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY: u32 = 19;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    unsafe extern "system" fn apply_to_own_window(hwnd: *mut c_void, l_param: isize) -> i32 {
        let mut pid = 0u32;
        // SAFETY: EnumWindows passes valid top-level window handles.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == std::process::id() {
                let val: i32 = if l_param != 0 { 1 } else { 0 };
                let hr = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    (&raw const val).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
                if hr != 0 {
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY,
                        (&raw const val).cast(),
                        std::mem::size_of::<i32>() as u32,
                    );
                }
            }
        }
        1
    }

    // SAFETY: Standard Win32 EnumWindows callback scoped strictly to HWNDs owned by this process.
    unsafe {
        EnumWindows(apply_to_own_window, if is_dark { 1 } else { 0 });
    }
}

#[cfg(not(windows))]
pub fn sync_window_dark_titlebar(_is_dark: bool) {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: SystemTime,
    pub identity: (u64, u64),
    pub links: u64,
    pub readonly: bool,
}

pub fn file_stamp(file: &File) -> io::Result<FileStamp> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let (identity, links) = file_identity(file)?;
    Ok(FileStamp {
        len: metadata.len(),
        modified: metadata.modified()?,
        identity,
        links,
        readonly: metadata.permissions().readonly(),
    })
}

#[cfg(windows)]
fn file_identity(file: &File) -> io::Result<((u64, u64), u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: a valid borrowed file handle and correctly sized writable output.
    let result = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful call initialized the structure.
    let info = unsafe { info.assume_init() };
    let file_index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((
        (u64::from(info.dwVolumeSerialNumber), file_index),
        u64::from(info.nNumberOfLinks),
    ))
}

#[cfg(unix)]
fn file_identity(file: &File) -> io::Result<((u64, u64), u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok(((metadata.dev(), metadata.ino()), metadata.nlink()))
}

#[cfg(not(any(windows, unix)))]
fn file_identity(_: &File) -> io::Result<((u64, u64), u64)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "file identity unavailable",
    ))
}

/// Check the opened handle against the expected absolute path, including
/// ancestors. Never accept a junction that redirects the package at open time.
pub fn check_open_path(file: &File, path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
        let mut buf = vec![0u16; 32768];
        // SAFETY: the file remains alive and the UTF-16 buffer is writable for
        // the advertised character count. Reject a truncated result.
        let n = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
        };
        if n == 0 || n as usize >= buf.len() {
            return Err(io::Error::last_os_error());
        }
        let actual = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize]));
        let desired = path.to_string_lossy().replace('/', r"\");
        let actual = actual.to_string_lossy();
        if !actual
            .trim_start_matches(r"\\?\")
            .eq_ignore_ascii_case(desired.trim_start_matches(r"\\?\"))
        {
            return Err(io::Error::other(
                "opened file path changed or crossed a link",
            ));
        }
    }
    #[cfg(not(windows))]
    if file_stamp(file)?.identity != file_stamp(&open_regular(path)?)?.identity
        || path.canonicalize()? != path
    {
        return Err(io::Error::other(
            "opened file path changed or crossed a link",
        ));
    }
    Ok(())
}

pub fn open_regular(path: &Path) -> io::Result<File> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "symbolic link is not supported",
        ));
    }
    let file = File::open(path)?;
    file_stamp(&file)?;
    Ok(file)
}

/// On Windows, request read/delete sharing only to retain an immutable data
/// generation while permitting atomic pathname replacement by Papyrus or other programs.
pub fn open_stable(path: &Path) -> io::Result<File> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "symbolic link is not supported",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    let file = options.open(path)?;
    file_stamp(&file)?;
    Ok(file)
}

/// Never use a replace-existing move for a workspace rename or its rollback.
#[cfg(windows)]
pub fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        units.push(0);
        Ok(units)
    }
    let from = wide(from)?;
    let to = wide(to)?;
    // SAFETY: both UTF-16 buffers are NUL terminated and live for the call.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn move_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from_meta = fs::symlink_metadata(from)?;
    if from_meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "symbolic link is not supported",
        ));
    }
    if from_meta.is_dir() {
        match fs::symlink_metadata(to) {
            Ok(_) if same_directory_entry(from, to) => return fs::rename(from, to),
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        return fs::rename(from, to);
    }
    if !from_meta.is_file() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    match fs::hard_link(from, to) {
        Ok(()) => {
            if let Err(err) = fs::remove_file(from) {
                let _ = fs::remove_file(to);
                return Err(err);
            }
            Ok(())
        }
        Err(err)
            if err.kind() == io::ErrorKind::AlreadyExists && same_directory_entry(from, to) =>
        {
            fs::rename(from, to)
        }
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn same_directory_entry(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if a.file_name() == b.file_name() {
        return false;
    }
    let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
        return false;
    };
    if (ma.dev(), ma.ino()) != (mb.dev(), mb.ino()) {
        return false;
    }
    match (
        a.parent().and_then(|p| fs::canonicalize(p).ok()),
        b.parent().and_then(|p| fs::canonicalize(p).ok()),
    ) {
        (Some(pa), Some(pb)) => pa == pb,
        _ => false,
    }
}

#[cfg(not(any(windows, unix)))]
fn same_directory_entry(_: &Path, _: &Path) -> bool {
    false
}

/// Locate regular non-symlink `.papyrus-*` temporary save files left behind in
/// `dir` after an interrupted atomic write. Files newer than `min_age` or
/// belonging to export/write-probe helpers are skipped to avoid touching active work.
pub fn find_orphaned_save_temps(dir: &Path, min_age: Duration) -> io::Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let now = SystemTime::now();
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(".papyrus-")
            || name_str.starts_with(".papyrus-write-probe-")
            || name_str.starts_with(".papyrus-pdf-")
            || name_str.starts_with(".papyrus-pandoc-")
        {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if !min_age.is_zero()
            && let Ok(modified) = meta.modified()
            && now.duration_since(modified).unwrap_or_default() < min_age
        {
            continue;
        }
        found.push(path);
    }
    found.sort();
    Ok(found)
}

/// Keep the original pathname intact until the complete temporary file is
/// flushed and the caller has revalidated its destination. No-clobber is used
/// for new files. Existing files are replaced atomically within the filesystem.
/// A separate process may still modify the destination between verification and rename.
pub fn atomic_write(
    path: &Path,
    replace: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    check_destination: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    atomic_write_with_sync(path, replace, write, File::sync_all, check_destination)
}

fn atomic_write_with_sync(
    path: &Path,
    replace: bool,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    sync: impl FnOnce(&File) -> io::Result<()>,
    mut check_destination: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".papyrus-")
        .tempfile_in(directory)?;
    write(temporary.as_file_mut())?;
    sync(temporary.as_file())?;
    let temporary_path = temporary.into_temp_path();
    if replace {
        replace_existing(temporary_path, path, &mut check_destination)?;
    } else {
        check_destination()?;
        temporary_path
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
    }
    Ok(())
}

#[cfg(windows)]
fn replace_existing(
    temporary: tempfile::TempPath,
    path: &Path,
    check_destination: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FileRenameInfoEx,
        SetFileInformationByHandle,
    };
    // These documented flags allow the old large-file generation to remain mapped
    // to its open handle after the target pathname is replaced.
    const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 1;
    const FILE_RENAME_POSIX_SEMANTICS: u32 = 2;
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let replacement: Vec<u16> = temporary.as_os_str().encode_wide().chain([0]).collect();
    let name = &destination[..destination.len() - 1];
    if name.contains(&0) || replacement[..replacement.len() - 1].contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name_bytes = std::mem::size_of_val(name);
    let name_bytes_u32 = u32::try_from(name_bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "destination path too long"))?;
    let size = std::mem::size_of::<FILE_RENAME_INFO>()
        .checked_add(name_bytes)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination path too long"))?;
    let size_u32 = u32::try_from(size)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "destination path too long"))?;
    const {
        assert!(std::mem::align_of::<FILE_RENAME_INFO>() <= std::mem::align_of::<usize>());
    }
    let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buffer` is `usize`-aligned (checked >= align_of::<FILE_RENAME_INFO>()),
    // zero-initialized, and large enough for `FILE_RENAME_INFO` plus `name_bytes`
    // (including the trailing NUL already covered by `FileName: [u16; 1]`).
    unsafe {
        (*info).Anonymous.Flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
        (*info).FileNameLength = name_bytes_u32;
        let name_buffer = buffer
            .as_mut_ptr()
            .cast::<u8>()
            .add(std::mem::offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), name_buffer, name.len());
    }
    let input = fs::OpenOptions::new()
        .access_mode(DELETE)
        .open(&temporary)?;
    for delay in [0, 30, 90] {
        if delay != 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        let attempt = || -> io::Result<()> {
            // Confirm this pathname can be deleted according to existing share modes
            // and retain a no-write-sharing guard throughout the final rename.
            let _guard = fs::OpenOptions::new()
                .access_mode(DELETE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .open(path)?;
            check_destination()?;
            check_windows_metadata(path, &destination)?;
            copy_windows_dacl(&destination, &replacement)?;
            check_destination()?;
            // SAFETY: the open file handle has DELETE access; `buffer` has at least `size_u32`
            // bytes initialized with the documented `FILE_RENAME_INFO` layout.
            if unsafe {
                SetFileInformationByHandle(
                    input.as_raw_handle(),
                    FileRenameInfoEx,
                    buffer.as_ptr().cast(),
                    size_u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };
        let mut attempt = attempt;
        match attempt() {
            Ok(()) => return Ok(()),
            Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) && delay != 90 => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!("finite retry sequence always returns")
}
#[cfg(not(windows))]
fn replace_existing(
    temporary: tempfile::TempPath,
    path: &Path,
    check_destination: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    check_destination()?;
    fs::set_permissions(&temporary, fs::metadata(path)?.permissions())?;
    temporary.persist(path).map_err(|error| error.error)
}

/// Retain the original discretionary ACL and whether its inheritance is protected.
/// Do not replace the original if permissions cannot be copied.
#[cfg(windows)]
fn copy_windows_dacl(destination: &[u16], replacement: &[u16]) -> io::Result<()> {
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetFileSecurityW, GetSecurityDescriptorControl,
        PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED, SetFileSecurityW,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    let mut size = 0u32;
    // SAFETY: valid path and writable size, a null descriptor with zero capacity requests size.
    let result = unsafe {
        GetFileSecurityW(
            destination.as_ptr(),
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut size,
        )
    };
    if result != 0 {
        return Err(io::Error::other(
            "unexpected GetFileSecurityW success on zero-length size query",
        ));
    }
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut descriptor = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
    let descriptor_ptr = descriptor.as_mut_ptr().cast();
    // SAFETY: `descriptor` is pointer-aligned and has at least `size` bytes of writable storage.
    if unsafe {
        GetFileSecurityW(
            destination.as_ptr(),
            DACL_SECURITY_INFORMATION,
            descriptor_ptr,
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut control = 0u16;
    let mut revision = 0u32;
    // SAFETY: the descriptor was initialized successfully and both outputs are writable.
    if unsafe { GetSecurityDescriptorControl(descriptor_ptr, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let inheritance = if control & SE_DACL_PROTECTED != 0 {
        PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        UNPROTECTED_DACL_SECURITY_INFORMATION
    };
    // SAFETY: valid descriptor and destination path.
    if unsafe {
        SetFileSecurityW(
            replacement.as_ptr(),
            DACL_SECURITY_INFORMATION | inheritance,
            descriptor_ptr,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn check_windows_metadata(path: &Path, destination: &[u16]) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_REPARSE_POINT, FindClose, FindFirstStreamW,
        FindNextStreamW, FindStreamInfoStandard, WIN32_FIND_STREAM_DATA,
    };
    let attrs = fs::symlink_metadata(path)?.file_attributes();
    if attrs & (FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "refusing to replace encrypted or reparse-point file; use Save As",
        ));
    }
    struct FindStreamGuard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for FindStreamGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an exclusively owned valid handle from `FindFirstStreamW`.
            unsafe {
                FindClose(self.0);
            }
        }
    }

    let mut data = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: valid NUL-terminated path and initialized output buffer of the documented size.
    let handle = unsafe {
        FindFirstStreamW(
            destination.as_ptr(),
            FindStreamInfoStandard,
            std::ptr::from_mut(&mut data).cast(),
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(());
        }
        return Err(error);
    }
    let guard = FindStreamGuard(handle);
    let name = String::from_utf16_lossy(
        &data.cStreamName[..data
            .cStreamName
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(data.cStreamName.len())],
    );
    // SAFETY: `guard.0` is an owned valid stream enumeration handle and `data` is writable.
    let has_next = unsafe { FindNextStreamW(guard.0, std::ptr::from_mut(&mut data).cast()) } != 0;
    let end_error = io::Error::last_os_error();
    drop(guard);
    if name != "::$DATA" || has_next {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file has extra data streams; use Save As to avoid discarding them",
        ));
    }
    if end_error.raw_os_error() != Some(ERROR_HANDLE_EOF as i32) {
        return Err(end_error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn sync_failure_never_reaches_destination_commit() {
        let directory = tempfile::tempdir().unwrap();
        for replace in [false, true] {
            let destination = directory
                .path()
                .join(if replace { "existing.md" } else { "new.md" });
            if replace {
                fs::write(&destination, b"original\r\n").unwrap();
            }
            let result = atomic_write_with_sync(
                &destination,
                replace,
                |file| file.write_all(b"complete replacement"),
                |_| Err(io::Error::other("simulated flush failure")),
                || panic!("destination verification/commit must not run after sync failure"),
            );
            assert_eq!(result.unwrap_err().to_string(), "simulated flush failure");
            if replace {
                assert_eq!(fs::read(&destination).unwrap(), b"original\r\n");
            } else {
                assert!(!destination.exists());
            }
            assert_eq!(
                fs::read_dir(directory.path()).unwrap().count(),
                usize::from(replace)
            );
        }
    }

    #[test]
    fn move_exclusive_protects_existing_files_and_supports_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.md");
        let dst = dir.path().join("dst.md");
        let occupied = dir.path().join("occupied.md");
        fs::write(&src, b"source").unwrap();
        fs::write(&occupied, b"keep").unwrap();

        assert!(move_exclusive(&src, &occupied).is_err());
        assert_eq!(fs::read(&src).unwrap(), b"source");
        assert_eq!(fs::read(&occupied).unwrap(), b"keep");

        move_exclusive(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"source");

        #[cfg(windows)]
        {
            let upper = dir.path().join("DST.MD");
            move_exclusive(&dst, &upper).unwrap();
            assert_eq!(fs::read(&upper).unwrap(), b"source");
        }

        let dir_a = dir.path().join("folder_a");
        let dir_b = dir.path().join("folder_b");
        let dir_exist = dir.path().join("folder_exist");
        fs::create_dir(&dir_a).unwrap();
        fs::write(dir_a.join("note.md"), b"inside").unwrap();
        fs::create_dir(&dir_exist).unwrap();

        assert!(move_exclusive(&dir_a, &dir_exist).is_err());
        assert!(dir_a.join("note.md").exists());

        move_exclusive(&dir_a, &dir_b).unwrap();
        assert!(!dir_a.exists());
        assert_eq!(fs::read(dir_b.join("note.md")).unwrap(), b"inside");
    }

    #[test]
    fn find_orphaned_save_temps_filters_probes_exports_and_recent_files() {
        let dir = tempfile::tempdir().unwrap();
        let save_tmp = dir.path().join(".papyrus-abc123");
        let probe = dir.path().join(".papyrus-write-probe-1");
        let pdf_tmp = dir.path().join(".papyrus-pdf-123");
        let pandoc_tmp = dir.path().join(".papyrus-pandoc-in-123.md");
        let normal = dir.path().join("notes.md");
        for p in [&save_tmp, &probe, &pdf_tmp, &pandoc_tmp, &normal] {
            fs::write(p, b"data").unwrap();
        }
        assert_eq!(
            find_orphaned_save_temps(dir.path(), Duration::ZERO).unwrap(),
            vec![save_tmp.clone()]
        );
        // Freshly written file is skipped when min_age is positive.
        assert!(
            find_orphaned_save_temps(dir.path(), Duration::from_secs(60))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn system_locale_tag_and_d3d11_preflight_succeed_safely() {
        let locale = system_locale_tag();
        assert!(!locale.trim().is_empty());
        assert!(!locale.contains('\0'));
        #[cfg(windows)]
        {
            let preflight = diagnostics::preflight_graphics();
            assert!(
                matches!(
                    preflight,
                    diagnostics::GraphicsPreflight::Hardware
                        | diagnostics::GraphicsPreflight::WarpFallback
                ),
                "expected D3D11 hardware or WARP preflight via System32, got: {preflight:?}"
            );
        }
    }
}
