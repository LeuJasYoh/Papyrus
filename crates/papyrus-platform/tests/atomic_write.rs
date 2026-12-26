use papyrus_platform::atomic_write;
use std::fs;
use std::io::{Error, Write};

#[test]
fn failures_leave_existing_destination_and_clean_temp() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("original.md");
    fs::write(&destination, "original").unwrap();
    assert!(
        atomic_write(
            &destination,
            true,
            |file| {
                file.write_all(b"partial")?;
                Err(Error::other("simulated write failure"))
            },
            || Ok(())
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&destination).unwrap(), "original");
    assert!(
        atomic_write(
            &destination,
            true,
            |file| file.write_all(b"replacement"),
            || Err(Error::other("simulated conflict"))
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&destination).unwrap(), "original");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn disk_full_mid_write_preserves_existing_bytes_and_cleans_temp() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("original.md");
    let original = b"original\x00bytes\r\n";
    fs::write(&destination, original).unwrap();
    let result = atomic_write(
        &destination,
        true,
        |file| {
            file.write_all(b"partial replacement")?;
            Err(Error::new(
                std::io::ErrorKind::StorageFull,
                "simulated disk full",
            ))
        },
        || Ok(()),
    );
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(fs::read(&destination).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn disk_full_on_new_destination_leaves_no_file_or_temp() {
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("new.md");
    let result = atomic_write(
        &destination,
        false,
        |file| {
            file.write_all(b"partial replacement")?;
            Err(Error::new(
                std::io::ErrorKind::StorageFull,
                "simulated disk full",
            ))
        },
        || Ok(()),
    );
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
    assert!(!destination.exists());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn windows_replacement_retries_sharing_violation() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().join("locked.md");
    fs::write(&destination, "original").unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&destination)
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(45));
        drop(held);
    });
    let tries = AtomicUsize::new(0);
    atomic_write(
        &destination,
        true,
        |file| file.write_all(b"replacement"),
        || {
            tries.fetch_add(1, Ordering::Relaxed);
            Ok(())
        },
    )
    .unwrap();
    release.join().unwrap();
    assert!(tries.load(Ordering::Relaxed) > 1);
    assert_eq!(fs::read_to_string(destination).unwrap(), "replacement");
}
