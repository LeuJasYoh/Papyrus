//! Windows Recycle Bin deletion (`SHFileOperationW` + `FOF_ALLOWUNDO`) and
//! Explorer reveal. Never permanently deletes user files with `fs::remove_file`.

use std::io;
use std::path::Path;

/// Moves `path` to the Windows Recycle Bin (`FO_DELETE` + `FOF_ALLOWUNDO`).
#[cfg(windows)]
pub fn move_to_recycle_bin(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };

    if !path.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "path not found"));
    }
    // MSDN requires fully qualified paths for thread-safe `SHFileOperationW`, and
    // `SHFileOperationW` does not accept `\\?\` verbatim prefixes.
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let clean = abs
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(Path::new)
        .unwrap_or(&abs);
    // SHFileOperationW requires a double-NUL terminated UTF-16 list; reject interior NULs
    // so `pFrom` can never address a second unintended path.
    let mut wide: Vec<u16> = clean.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: wide.as_ptr(),
        pTo: ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: ptr::null_mut(),
        lpszProgressTitle: ptr::null(),
    };

    // SAFETY: `wide` is valid double-NUL terminated UTF-16 for the duration of `SHFileOperationW`.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted != 0 {
        return Err(io::Error::other(format!(
            "SHFileOperationW recycle-bin delete failed (code {code})"
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn move_to_recycle_bin(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Recycle Bin delete is only implemented on Windows",
    ))
}

/// Opens Windows Explorer and selects `path`.
#[cfg(windows)]
pub fn reveal_in_file_manager(path: &Path) -> io::Result<()> {
    std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", path.display()))
        .spawn()?;
    Ok(())
}

#[cfg(not(windows))]
pub fn reveal_in_file_manager(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "File manager reveal is only implemented on Windows",
    ))
}
