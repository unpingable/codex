#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]

use codex_apply_patch::ApplyPatchError;
use codex_apply_patch::ApplyPatchOptions;
use codex_apply_patch::apply_patch_with_options;
use codex_exec_server::ExecServerRuntimePaths;
use codex_exec_server::ExecutorFileSystem;
use codex_exec_server::FileSystemSandboxContext;
use codex_exec_server::LocalFileSystem;
use codex_exec_server::PublishCompleteFileIfAbsentSupport;
use codex_exec_server::WriteFileOptions;
use codex_linux_atomic_publication_helper::HELPER_BINARY_NAME;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_path_uri::PathUri;
use std::error::Error;
use std::fs;
use std::io::Read;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::ExitStatus;
use tempfile::TempDir;

const QUALIFIED_HELPER_ENV: &str = "CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER";
const CONTROL_FD_ENV: &str = "CODEX_ATOMIC_PUBLICATION_TEST_CONTROL_FD";
const CHILD_ROLE_ENV: &str = "CODEX_ATOMIC_PUBLICATION_APPLY_PATCH_CHILD";
const CHILD_HELPER_ENV: &str = "CODEX_ATOMIC_PUBLICATION_APPLY_PATCH_HELPER";
const CHILD_TARGET_ENV: &str = "CODEX_ATOMIC_PUBLICATION_APPLY_PATCH_TARGET";
const CHILD_CONTENT_ENV: &str = "CODEX_ATOMIC_PUBLICATION_APPLY_PATCH_CONTENT";
const CONTENT: &[u8] = b"complete apply_patch Add bytes";
const EXPECTED_CONTENT: &[u8] = b"complete apply_patch Add bytes\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Phase {
    BeforePrivateCreation = 1,
    PrivateObjectCreated = 2,
    PartialContentWritten = 3,
    CompleteContentWritten = 4,
    BeforePublication = 5,
    AfterPublication = 6,
    BeforeReply = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ApplyPatchChildOutcome {
    Applied,
    ExpectedStateMismatch,
    Unsupported,
    NoMutationFailure,
    OutcomeUnknown,
    Other,
}

impl ApplyPatchChildOutcome {
    fn exit_code(self) -> i32 {
        match self {
            Self::Applied => 0,
            Self::ExpectedStateMismatch => 1,
            Self::Unsupported => 2,
            Self::NoMutationFailure => 3,
            Self::OutcomeUnknown => 4,
            Self::Other => 5,
        }
    }

    fn from_exit_status(status: ExitStatus) -> Self {
        let code = status.code().unwrap_or(Self::Other.exit_code());
        match code {
            0 => Self::Applied,
            1 => Self::ExpectedStateMismatch,
            2 => Self::Unsupported,
            3 => Self::NoMutationFailure,
            4 => Self::OutcomeUnknown,
            _ => Self::Other,
        }
    }
}

struct ControlledApplyPatch {
    child: Child,
    control: UnixStream,
}

impl ControlledApplyPatch {
    fn spawn(helper: &Path, target: &Path, content: &[u8]) -> Result<Self, Box<dyn Error>> {
        let (control, child_control) = UnixStream::pair()?;
        let child_fd = child_control.as_raw_fd();
        let flags = unsafe { libc::fcntl(child_fd, libc::F_GETFD) };
        if flags < 0
            || unsafe { libc::fcntl(child_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let child = Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg("controlled_apply_patch_child")
            .arg("--nocapture")
            .env(CHILD_ROLE_ENV, "1")
            .env(CHILD_HELPER_ENV, helper)
            .env(CHILD_TARGET_ENV, target)
            .env(CHILD_CONTENT_ENV, String::from_utf8_lossy(content).as_ref())
            .env(CONTROL_FD_ENV, child_fd.to_string())
            .spawn()?;
        drop(child_control);
        Ok(Self { child, control })
    }

    fn event(&mut self) -> Result<Phase, Box<dyn Error>> {
        let mut bytes = [0_u8; 29];
        self.control.read_exact(&mut bytes)?;
        Ok(match bytes[0] {
            1 => Phase::BeforePrivateCreation,
            2 => Phase::PrivateObjectCreated,
            3 => Phase::PartialContentWritten,
            4 => Phase::CompleteContentWritten,
            5 => Phase::BeforePublication,
            6 => Phase::AfterPublication,
            7 => Phase::BeforeReply,
            phase => return Err(format!("unknown helper phase {phase}").into()),
        })
    }

    fn reach(&mut self, target: Phase) -> Result<(), Box<dyn Error>> {
        loop {
            let phase = self.event()?;
            if phase == target {
                return Ok(());
            }
            self.resume()?;
        }
    }

    fn resume(&mut self) -> Result<(), Box<dyn Error>> {
        self.control.write_all(&[0])?;
        Ok(())
    }

    fn inject_failure(&mut self) -> Result<(), Box<dyn Error>> {
        self.control.write_all(&[1])?;
        Ok(())
    }

    fn finish(mut self) -> Result<ApplyPatchChildOutcome, Box<dyn Error>> {
        let status = self.child.wait()?;
        Ok(ApplyPatchChildOutcome::from_exit_status(status))
    }

    fn helper_pid(&self) -> Result<u32, Box<dyn Error>> {
        let task_root = PathBuf::from(format!("/proc/{}/task", self.child.id()));
        let mut children = Vec::new();
        for task in fs::read_dir(task_root)? {
            let contents = fs::read_to_string(task?.path().join("children"))?;
            children.extend(
                contents
                    .split_whitespace()
                    .map(str::parse)
                    .collect::<Result<Vec<u32>, _>>()?,
            );
        }
        children.sort_unstable();
        children.dedup();
        assert_eq!(children.len(), 1);
        Ok(children[0])
    }
}

#[test]
fn apply_patch_strong_add_publishes_complete_content() -> Result<(), Box<dyn Error>> {
    let Some(source_helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    let helper_dir = TempDir::new()?;
    let helper = helper_dir.path().join(HELPER_BINARY_NAME);
    fs::hard_link(source_helper, &helper)?;
    let file_system = local_file_system_for_sibling(helper)?;
    assert_eq!(
        run_async(file_system.publish_complete_file_if_absent_support(no_follow(), None))?,
        PublishCompleteFileIfAbsentSupport::Supported
    );

    let directory = TempDir::new()?;
    let target = directory.path().join("added");
    let patch = format!(
        "*** Begin Patch\n*** Add File: {}\n+complete apply_patch Add bytes\n*** End Patch",
        target.display()
    );
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    run_apply_patch(apply_patch_with_options(
        &patch,
        ApplyPatchOptions {
            follow_symlinks: false,
            ..Default::default()
        },
        &PathUri::from_host_native_path(directory.path())?,
        &mut stdout,
        &mut stderr,
        &file_system,
        /*sandbox*/ None,
    ))?;
    assert_eq!(fs::read(&target)?, EXPECTED_CONTENT);
    Ok(())
}

#[test]
fn apply_patch_strong_add_preserves_destination_race() -> Result<(), Box<dyn Error>> {
    let Some(source_helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    let helper_dir = TempDir::new()?;
    let helper = helper_dir.path().join(HELPER_BINARY_NAME);
    fs::hard_link(source_helper, &helper)?;

    let directory = TempDir::new()?;
    let target = directory.path().join("race");
    let mut process = ControlledApplyPatch::spawn(&helper, &target, b"private B")?;
    process.reach(Phase::BeforePublication)?;
    fs::write(&target, b"concurrent writer")?;
    process.resume()?;
    let outcome = process.finish()?;
    assert_eq!(outcome, ApplyPatchChildOutcome::ExpectedStateMismatch);
    assert_eq!(fs::read(target)?, b"concurrent writer");
    Ok(())
}

#[test]
fn apply_patch_strong_add_is_absent_until_publication() -> Result<(), Box<dyn Error>> {
    let Some(source_helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    let helper_dir = TempDir::new()?;
    let helper = helper_dir.path().join(HELPER_BINARY_NAME);
    fs::hard_link(source_helper, &helper)?;

    let directory = TempDir::new()?;
    let target = directory.path().join("visible");
    let mut process = ControlledApplyPatch::spawn(&helper, &target, CONTENT)?;
    for expected in [
        Phase::BeforePrivateCreation,
        Phase::PrivateObjectCreated,
        Phase::PartialContentWritten,
        Phase::CompleteContentWritten,
        Phase::BeforePublication,
    ] {
        assert_eq!(process.event()?, expected);
        assert!(!target.exists());
        process.resume()?;
    }
    assert_eq!(process.event()?, Phase::AfterPublication);
    assert_eq!(fs::read(&target)?, EXPECTED_CONTENT);
    process.resume()?;
    assert_eq!(process.event()?, Phase::BeforeReply);
    process.resume()?;
    let outcome = process.finish()?;
    assert_eq!(outcome, ApplyPatchChildOutcome::Applied);
    Ok(())
}

#[test]
fn apply_patch_strong_add_outcome_unknown_after_publication() -> Result<(), Box<dyn Error>> {
    let Some(source_helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    let helper_dir = TempDir::new()?;
    let helper = helper_dir.path().join(HELPER_BINARY_NAME);
    fs::hard_link(source_helper, &helper)?;

    let directory = TempDir::new()?;
    let target = directory.path().join("unknown");
    let mut process = ControlledApplyPatch::spawn(&helper, &target, CONTENT)?;
    process.reach(Phase::AfterPublication)?;
    assert_eq!(fs::read(&target)?, EXPECTED_CONTENT);
    let result = unsafe { libc::kill(process.helper_pid()? as libc::pid_t, libc::SIGKILL) };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let outcome = process.finish()?;
    assert_eq!(outcome, ApplyPatchChildOutcome::OutcomeUnknown);
    Ok(())
}

#[test]
fn apply_patch_strong_add_no_mutation_failure_before_publication() -> Result<(), Box<dyn Error>> {
    let Some(source_helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    let helper_dir = TempDir::new()?;
    let helper = helper_dir.path().join(HELPER_BINARY_NAME);
    fs::hard_link(source_helper, &helper)?;

    let directory = TempDir::new()?;
    let target = directory.path().join("failed");
    let mut process = ControlledApplyPatch::spawn(&helper, &target, CONTENT)?;
    process.reach(Phase::PartialContentWritten)?;
    process.inject_failure()?;
    let outcome = process.finish()?;
    assert_eq!(outcome, ApplyPatchChildOutcome::NoMutationFailure);
    assert!(!target.exists());
    Ok(())
}

#[test]
fn apply_patch_add_is_unsupported_on_follow() -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let target = directory.path().join("follow");
    let patch = format!(
        "*** Begin Patch\n*** Add File: {}\n+content\n*** End Patch",
        target.display()
    );
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result = run_apply_patch(apply_patch_with_options(
        &patch,
        ApplyPatchOptions::default(),
        &PathUri::from_host_native_path(directory.path())?,
        &mut stdout,
        &mut stderr,
        &local_file_system_without_helper()?,
        /*sandbox*/ None,
    ));
    let failure = result.expect_err("Follow Add should be unsupported");
    let (error, _delta) = failure.into_parts();
    assert!(
        matches!(error, ApplyPatchError::PublishCompleteFileUnsupported(_)),
        "unexpected error: {error}"
    );
    assert!(!target.exists());
    Ok(())
}

#[test]
fn apply_patch_add_is_unsupported_in_sandbox() -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let target = directory.path().join("sandbox");
    let patch = format!(
        "*** Begin Patch\n*** Add File: {}\n+content\n*** End Patch",
        target.display()
    );
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let sandbox = FileSystemSandboxContext::from_permission_profile(
        PermissionProfile::from_runtime_permissions(
            &FileSystemSandboxPolicy::restricted(Vec::new()),
            NetworkSandboxPolicy::Restricted,
        ),
    );
    let result = run_apply_patch(apply_patch_with_options(
        &patch,
        ApplyPatchOptions {
            follow_symlinks: false,
            ..Default::default()
        },
        &PathUri::from_host_native_path(directory.path())?,
        &mut stdout,
        &mut stderr,
        &local_file_system_without_helper()?,
        Some(&sandbox),
    ));
    let failure = result.expect_err("sandboxed Add should be unsupported");
    let (error, _delta) = failure.into_parts();
    assert!(
        matches!(error, ApplyPatchError::PublishCompleteFileUnsupported(_)),
        "unexpected error: {error}"
    );
    assert!(!target.exists());
    Ok(())
}

#[test]
fn controlled_apply_patch_child() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(CHILD_ROLE_ENV).is_none() {
        return Ok(());
    }
    let helper = PathBuf::from(std::env::var_os(CHILD_HELPER_ENV).ok_or("missing helper")?);
    let target = PathBuf::from(std::env::var_os(CHILD_TARGET_ENV).ok_or("missing target")?);
    let content = std::env::var(CHILD_CONTENT_ENV)?;
    let file_system = local_file_system_for_sibling(helper)?;
    let patch = format!(
        "*** Begin Patch\n*** Add File: {}\n+{}\n*** End Patch",
        target.display(),
        String::from_utf8_lossy(content.as_bytes())
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let outcome = rt.block_on(async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = apply_patch_with_options(
            &patch,
            ApplyPatchOptions {
                follow_symlinks: false,
                ..Default::default()
            },
            &PathUri::from_host_native_path(target.parent().unwrap()).unwrap(),
            &mut stdout,
            &mut stderr,
            &file_system,
            /*sandbox*/ None,
        )
        .await;
        match result {
            Ok(_) => ApplyPatchChildOutcome::Applied,
            Err(failure) => {
                let (error, _delta) = failure.into_parts();
                match error {
                    ApplyPatchError::ExpectedStateMismatch(_) => {
                        ApplyPatchChildOutcome::ExpectedStateMismatch
                    }
                    ApplyPatchError::PublishCompleteFileUnsupported(_) => {
                        ApplyPatchChildOutcome::Unsupported
                    }
                    ApplyPatchError::NoMutationFailure { .. } => {
                        ApplyPatchChildOutcome::NoMutationFailure
                    }
                    ApplyPatchError::OutcomeUnknown { .. } => {
                        ApplyPatchChildOutcome::OutcomeUnknown
                    }
                    _ => ApplyPatchChildOutcome::Other,
                }
            }
        }
    });
    std::process::exit(outcome.exit_code());
}

fn local_file_system_for_sibling(helper: PathBuf) -> Result<LocalFileSystem, Box<dyn Error>> {
    let parent = helper.parent().ok_or("helper has no parent")?;
    assert_eq!(helper.file_name(), Some(HELPER_BINARY_NAME.as_ref()));
    let runtime_paths = ExecServerRuntimePaths::new(parent.join("codex"), None)?;
    Ok(LocalFileSystem::with_runtime_paths(runtime_paths))
}

fn local_file_system_without_helper() -> Result<LocalFileSystem, Box<dyn Error>> {
    let runtime_paths =
        ExecServerRuntimePaths::new(std::env::current_exe()?, /*linux_sandbox*/ None)?;
    Ok(LocalFileSystem::with_runtime_paths(runtime_paths))
}

fn no_follow() -> WriteFileOptions {
    WriteFileOptions {
        follow_symlinks: false,
    }
}

fn run_apply_patch(
    future: impl std::future::Future<
        Output = Result<codex_apply_patch::AppliedPatchDelta, codex_apply_patch::ApplyPatchFailure>,
    >,
) -> Result<codex_apply_patch::AppliedPatchDelta, codex_apply_patch::ApplyPatchFailure> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

fn run_async<T>(
    future: impl std::future::Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(future)
}
