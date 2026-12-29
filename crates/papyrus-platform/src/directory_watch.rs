//! Directory name changes are hints. Callers still reconcile periodically and
//! independently validate the original file before saving.
use std::{io, path::Path};

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW,
        FindNextChangeNotification,
    },
    System::Threading::WaitForSingleObject,
};

/// Unique owner of a kernel notification handle, transferable from the scan worker.
pub struct DirectoryWatch {
    #[cfg(windows)]
    handle: HANDLE,
}

// SAFETY: A Win32 change-notification `HANDLE` is a process-wide kernel handle
// exclusively owned by `DirectoryWatch` (never duplicated, and all operations require
// `&mut self`), so moving ownership across threads is safe. Intentionally `!Sync`.
#[cfg(windows)]
unsafe impl Send for DirectoryWatch {}

#[cfg(windows)]
impl DirectoryWatch {
    pub fn open(path: &Path) -> io::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        wide.push(0);
        // SAFETY: wide is NUL terminated and lives across the call.
        let handle = unsafe {
            FindFirstChangeNotificationW(
                wide.as_ptr(),
                1,
                FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle })
    }

    /// Rearm before scanning so changes during a scan trigger another refresh.
    pub fn changed(&mut self) -> io::Result<bool> {
        let handle = self.handle;
        // SAFETY: the unique owner keeps the handle live for both calls.
        unsafe {
            match WaitForSingleObject(handle, 0) {
                WAIT_TIMEOUT => Ok(false),
                WAIT_OBJECT_0 if FindNextChangeNotification(handle) != 0 => Ok(true),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}

#[cfg(windows)]
impl Drop for DirectoryWatch {
    fn drop(&mut self) {
        // SAFETY: only open creates an owner and this handle is never duplicated.
        unsafe {
            FindCloseChangeNotification(self.handle);
        }
    }
}

#[cfg(not(windows))]
impl DirectoryWatch {
    pub fn open(_: &Path) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn changed(&mut self) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(test, windows))]
#[test]
fn notices_nested_creation_and_rearms_after_removal() {
    let root = tempfile::tempdir().unwrap();
    let sub = root.path().join("nested");
    std::fs::create_dir(&sub).unwrap();
    let mut watch = DirectoryWatch::open(root.path()).unwrap();
    assert!(!watch.changed().unwrap());
    let path = sub.join("文档.md");
    for create in [true, false] {
        if create {
            std::fs::write(&path, "test").unwrap()
        } else {
            std::fs::remove_file(&path).unwrap()
        }
        let start = std::time::Instant::now();
        while !watch.changed().unwrap() {
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[cfg(all(test, windows))]
#[test]
fn notices_nested_modification_and_rename() {
    let root = tempfile::tempdir().unwrap();
    let sub = root.path().join("笔记");
    std::fs::create_dir(&sub).unwrap();
    let path = sub.join("原文件.md");
    std::fs::write(&path, "# 初始内容\n").unwrap();
    let mut watch = DirectoryWatch::open(root.path()).unwrap();
    let _ = watch.changed();

    // Modify file content
    std::fs::write(&path, "# 更新后的中文内容\n新增一段文字").unwrap();
    let start = std::time::Instant::now();
    while !watch.changed().unwrap() {
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Rename / move file
    let moved = sub.join("重命名.md");
    std::fs::rename(&path, &moved).unwrap();
    let start = std::time::Instant::now();
    while !watch.changed().unwrap() {
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
