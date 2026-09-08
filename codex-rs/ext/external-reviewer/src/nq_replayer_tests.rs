use super::*;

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
