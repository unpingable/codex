use super::*;

#[test]
fn fifo_device_directory_and_symlink_are_refused_before_reading() {
    use std::os::unix::ffi::OsStrExt;
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("fifo");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: valid NUL-terminated owned fixture pathname and fixed mode.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let started = std::time::Instant::now();
    assert!(PinnedReplayer::snapshot(&fifo, "unused").is_err());
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert!(PinnedReplayer::snapshot(Path::new("/dev/zero"), "unused").is_err());
    assert!(PinnedReplayer::snapshot(directory.path(), "unused").is_err());
    let link = directory.path().join("link");
    std::os::unix::fs::symlink("/usr/bin/true", &link).unwrap();
    assert!(PinnedReplayer::snapshot(&link, "unused").is_err());
}

#[test]
fn admitted_snapshot_survives_pathname_replacement_and_rejects_content_mutation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nq");
    // This is a local byte-substitution fixture, not an executable test stub.
    let bytes = b"\x7fELFbound fixture";
    std::fs::write(&path, bytes).unwrap();
    let pin = format!("sha256:{:x}", Sha256::digest(bytes));
    let mut snapshot = PinnedReplayer::snapshot(&path, &pin).unwrap();
    std::fs::write(&path, b"replacement").unwrap();
    assert_eq!(std::fs::read(snapshot.path()).unwrap(), bytes);
    assert!(snapshot.file.write_all(b"mutation").is_err());
    assert!(PinnedReplayer::snapshot(&path, &pin).is_err());
}
