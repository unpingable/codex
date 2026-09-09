#![cfg(target_os = "linux")]

use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::NetworkSandboxPolicy;
use pretty_assertions::assert_eq;
use std::process::Command;

#[test]
#[ignore = "requires authorized local bubblewrap/user namespaces; actual nested execution qualification"]
fn sealed_image_executes_nested_command_and_keeps_write_boundary() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let denied = outside.path().join("must-not-exist");
    let profile = PermissionProfile::workspace_write_with(
        &[],
        NetworkSandboxPolicy::Restricted,
        /*exclude_tmpdir_env_var*/ true,
        /*exclude_slash_tmp*/ true,
    );
    let output = Command::new("python3")
        .arg("-c")
        .arg(r#"
import fcntl, os, sys
fd = os.memfd_create('codex-nested-helper-test', os.MFD_ALLOW_SEALING)
with open(sys.argv[1], 'rb') as source:
    while chunk := source.read(1024 * 1024):
        offset = 0
        while offset < len(chunk):
            offset += os.write(fd, chunk[offset:])
fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL)
os.execve(fd, [sys.argv[1], *sys.argv[2:]], os.environ)
"#)
        .arg(env!("CARGO_BIN_EXE_codex-linux-sandbox"))
        .arg("--sandbox-policy-cwd").arg(workspace.path())
        .arg("--command-cwd").arg(workspace.path())
        .arg("--permission-profile").arg(serde_json::to_string(&profile).unwrap())
        .arg("--").arg("/bin/sh").arg("-c")
        .arg("printf nested-image > allowed; if printf forbidden > \"$1\"; then exit 41; fi; test -f allowed")
        .arg("qualification").arg(&denied)
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(workspace.path().join("allowed")).unwrap(),
        b"nested-image"
    );
    assert!(!denied.exists());
}
