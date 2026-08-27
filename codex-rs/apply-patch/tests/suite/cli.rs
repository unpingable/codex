use assert_cmd::Command;
use codex_apply_patch::CODEX_APPLY_PATCH_NO_FOLLOW_ENV_VAR;
use std::fs;
use tempfile::tempdir;

fn apply_patch_command() -> anyhow::Result<Command> {
    Ok(Command::new(codex_utils_cargo_bin::cargo_bin(
        "apply_patch",
    )?))
}

#[cfg(target_os = "linux")]
fn helper_available() -> bool {
    std::env::var_os("CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER").is_some()
}

#[cfg(not(target_os = "linux"))]
fn helper_available() -> bool {
    false
}

#[test]
fn test_apply_patch_cli_add_and_update() -> anyhow::Result<()> {
    if !helper_available() {
        eprintln!("skipping: qualified atomic publication helper is unavailable");
        return Ok(());
    }
    let tmp = tempdir()?;
    let file = "cli_test.txt";
    let absolute_path = tmp.path().join(file);

    // 1) Add a file
    let add_patch = format!(
        r#"*** Begin Patch
*** Add File: {file}
+hello
*** End Patch"#
    );
    apply_patch_command()?
        .arg(add_patch)
        .current_dir(tmp.path())
        .env(
            "CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER",
            std::env::var_os("CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER").unwrap(),
        )
        .env(CODEX_APPLY_PATCH_NO_FOLLOW_ENV_VAR, "1")
        .assert()
        .success()
        .stdout(format!("Success. Updated the following files:\nA {file}\n"));
    assert_eq!(fs::read_to_string(&absolute_path)?, "hello\n");

    // 2) Update the file
    let update_patch = format!(
        r#"*** Begin Patch
*** Update File: {file}
@@
-hello
+world
*** End Patch"#
    );
    apply_patch_command()?
        .arg(update_patch)
        .current_dir(tmp.path())
        .assert()
        .success()
        .stdout(format!("Success. Updated the following files:\nM {file}\n"));
    assert_eq!(fs::read_to_string(&absolute_path)?, "world\n");

    Ok(())
}

#[test]
fn test_apply_patch_cli_stdin_add_and_update() -> anyhow::Result<()> {
    if !helper_available() {
        eprintln!("skipping: qualified atomic publication helper is unavailable");
        return Ok(());
    }
    let tmp = tempdir()?;
    let file = "cli_test_stdin.txt";
    let absolute_path = tmp.path().join(file);

    // 1) Add a file via stdin
    let add_patch = format!(
        r#"*** Begin Patch
*** Add File: {file}
+hello
*** End Patch"#
    );
    apply_patch_command()?
        .current_dir(tmp.path())
        .env(
            "CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER",
            std::env::var_os("CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER").unwrap(),
        )
        .env(CODEX_APPLY_PATCH_NO_FOLLOW_ENV_VAR, "1")
        .write_stdin(add_patch)
        .assert()
        .success()
        .stdout(format!("Success. Updated the following files:\nA {file}\n"));
    assert_eq!(fs::read_to_string(&absolute_path)?, "hello\n");

    // 2) Update the file via stdin
    let update_patch = format!(
        r#"*** Begin Patch
*** Update File: {file}
@@
-hello
+world
*** End Patch"#
    );
    apply_patch_command()?
        .current_dir(tmp.path())
        .write_stdin(update_patch)
        .assert()
        .success()
        .stdout(format!("Success. Updated the following files:\nM {file}\n"));
    assert_eq!(fs::read_to_string(&absolute_path)?, "world\n");

    Ok(())
}
