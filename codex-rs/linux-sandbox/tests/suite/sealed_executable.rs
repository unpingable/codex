#![cfg(target_os = "linux")]

use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::NetworkSandboxPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::process::Command;

#[test]
#[ignore = "requires authorized local bubblewrap/user namespaces; actual nested execution qualification"]
fn sealed_image_executes_nested_command_and_keeps_write_boundary() {
    for image_mode in ["named", "sealed"] {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let denied = outside.path().join("must-not-exist");
        let profile = PermissionProfile::workspace_write_with(
            &[],
            NetworkSandboxPolicy::Restricted,
            /*exclude_tmpdir_env_var*/ true,
            /*exclude_slash_tmp*/ true,
        )
        .materialize_project_roots_with_workspace_roots(&[AbsolutePathBuf::try_from(
            workspace.path(),
        )
        .unwrap()]);
        // The native helper consumes already-materialized permissions. A cwd alone
        // is not a writable-root grant; both image modes receive this exact root.
        let executable = env!("CARGO_BIN_EXE_codex-linux-sandbox");
        let mut command = if image_mode == "sealed" {
            let mut command = Command::new("python3");
            command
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
        .arg(executable);
            command
        } else {
            Command::new(executable)
        };
        // Like the actual caller, enter the command cwd before invoking the
        // helper. --command-cwd describes that cwd; it is not a chdir request.
        let output = command.current_dir(workspace.path())
        .arg("--sandbox-policy-cwd").arg(workspace.path())
        .arg("--command-cwd").arg(workspace.path())
        .arg("--permission-profile").arg(serde_json::to_string(&profile).unwrap())
        .arg("--").arg("/bin/sh").arg("-c")
        .arg("test \"$PWD\" = \"$2\" || exit 42; printf nested-image > allowed; if printf forbidden > \"$1\"; then exit 41; fi; test -f allowed")
        .arg("qualification").arg(&denied).arg(workspace.path())
        .output().unwrap();
        assert!(output.status.success(), "{image_mode}: {output:?}");
        assert_eq!(
            std::fs::read(workspace.path().join("allowed")).unwrap(),
            b"nested-image"
        );
        assert!(!denied.exists());
    }
}
