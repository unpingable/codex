use super::current_executable;
use pretty_assertions::assert_eq;
use std::os::unix::fs::MetadataExt;
use std::process::Command;

#[test]
fn ordinary_executable_keeps_its_path() {
    assert_eq!(
        current_executable().unwrap(),
        std::env::current_exe().unwrap()
    );
}

#[test]
fn sealed_executable_can_launch_child_through_helper_alias() {
    let output = Command::new("python3")
        .arg("-c")
        .arg(
            r#"
import fcntl, os, sys
fd = os.memfd_create('codex-arg0-qualification', os.MFD_ALLOW_SEALING)
with open(sys.argv[1], 'rb') as source:
    while chunk := source.read(1024 * 1024):
        offset = 0
        while offset < len(chunk):
            offset += os.write(fd, chunk[offset:])
fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL)
os.execve(fd, [sys.argv[1], '--exact', 'executable::tests::sealed_child_probe', '--ignored', '--nocapture'], dict(os.environ, CODEX_ARG0_SEALED_PROBE='1'))
"#,
        )
        .arg(std::env::current_exe().unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
#[ignore = "runs only in a sealed executable subprocess"]
fn sealed_child_probe() {
    assert_eq!(std::env::var("CODEX_ARG0_SEALED_PROBE").unwrap(), "1");
    assert!(!std::env::current_exe().unwrap().exists());
    let executable = current_executable().unwrap();
    assert_eq!(
        executable,
        std::path::PathBuf::from(format!("/proc/{}/exe", std::process::id()))
    );
    let expected = std::fs::metadata("/proc/self/exe").unwrap();
    let observed = std::fs::metadata(&executable).unwrap();
    assert_eq!(
        (observed.dev(), observed.ino()),
        (expected.dev(), expected.ino())
    );
    let directory = tempfile::tempdir().unwrap();
    let alias = directory.path().join("apply_patch");
    std::os::unix::fs::symlink(executable, &alias).unwrap();
    let output = Command::new(alias).arg("--list").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("sealed_child_probe")
    );
}
