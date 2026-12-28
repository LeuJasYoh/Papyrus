pub mod clipboard;
pub mod diagnostics;
pub mod directory_watch;
pub mod http;
pub mod spellcheck;
pub mod trash;

use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::SystemTime;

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
    // No portable exclusive directory rename in std. Fail closed on unsupported moves.
    if !fs::symlink_metadata(from)?.is_file() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    fs::hard_link(from, to)?;
    fs::remove_file(from)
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
    let name_bytes = std::mem::size_of_val(name);
    let size = std::mem::size_of::<FILE_RENAME_INFO>() + name_bytes;
    let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the buffer has pointer alignment, enough capacity for the structure and name,
    // is zero initialized, and uses the FFI type's exact layout.
    unsafe {
        (*info).Anonymous.Flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
        (*info).FileNameLength = name_bytes as u32;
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
            // SAFETY: the open file handle has DELETE access; the buffer has the required layout.
            if unsafe {
                SetFileInformationByHandle(
                    input.as_raw_handle(),
                    FileRenameInfoEx,
                    buffer.as_ptr().cast(),
                    size as u32,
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
    if result != 0 || size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut descriptor = vec![0u32; (size as usize).div_ceil(4)];
    let descriptor_ptr = descriptor.as_mut_ptr().cast();
    // SAFETY: descriptor is correctly aligned and has at least size bytes of writable storage.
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
    if handle == INVALID_HANDLE_VALUE {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
            return Ok(());
        }
        return Err(error);
    }
    let name = String::from_utf16_lossy(
        &data.cStreamName[..data
            .cStreamName
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(data.cStreamName.len())],
    );
    // SAFETY: owned valid stream enumeration handle and writable output buffer.
    let has_next = unsafe { FindNextStreamW(handle, std::ptr::from_mut(&mut data).cast()) } != 0;
    let end_error = io::Error::last_os_error();
    // SAFETY: enumeration handle is closed once.
    unsafe { FindClose(handle) };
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
}
