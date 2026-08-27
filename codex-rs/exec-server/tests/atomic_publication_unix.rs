#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]

use codex_exec_server::ExecServerRuntimePaths;
use codex_exec_server::ExecutorFileSystem;
use codex_exec_server::FileSystemSandboxContext;
use codex_exec_server::LocalFileSystem;
use codex_exec_server::PublishCompleteFileIfAbsentOutcome;
use codex_exec_server::PublishCompleteFileIfAbsentSupport;
use codex_exec_server::WriteFileOptions;
use codex_linux_atomic_publication_helper::HELPER_BINARY_NAME;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemAccessMode;
use codex_protocol::permissions::FileSystemPath;
use codex_protocol::permissions::FileSystemSandboxEntry;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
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
use tempfile::TempDir;

const QUALIFIED_HELPER_ENV: &str = "CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER";
const CONTROL_FD_ENV: &str = "CODEX_ATOMIC_PUBLICATION_TEST_CONTROL_FD";
const CHILD_ROLE_ENV: &str = "CODEX_ATOMIC_PUBLICATION_BACKEND_CHILD";
const CHILD_HELPER_ENV: &str = "CODEX_ATOMIC_PUBLICATION_BACKEND_HELPER";
const CHILD_TARGET_ENV: &str = "CODEX_ATOMIC_PUBLICATION_BACKEND_TARGET";
const CHILD_EXPECTED_ENV: &str = "CODEX_ATOMIC_PUBLICATION_BACKEND_EXPECTED";
const CONTENT: &[u8] = b"complete backend publication bytes";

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

struct ControlledBackend {
    child: Child,
    control: UnixStream,
}

impl ControlledBackend {
    fn spawn(helper: &Path, target: &Path, expected: &str) -> Result<Self, Box<dyn Error>> {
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
            .arg("controlled_backend_child")
            .arg("--nocapture")
            .env(CHILD_ROLE_ENV, "1")
            .env(CHILD_HELPER_ENV, helper)
            .env(CHILD_TARGET_ENV, target)
            .env(CHILD_EXPECTED_ENV, expected)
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

    fn finish(mut self) -> Result<(), Box<dyn Error>> {
        let status = self.child.wait()?;
        if !status.success() {
            return Err(format!("controlled backend child failed with {status}").into());
        }
        Ok(())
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
fn publish_complete_file_backend_qualification() -> Result<(), Box<dyn Error>> {
    let Some(source_helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    let helper_dir = TempDir::new()?;
    let helper = helper_dir.path().join(HELPER_BINARY_NAME);
    fs::hard_link(source_helper, &helper)?;
    let file_system = local_file_system_for_sibling(helper.clone())?;
    assert_eq!(
        run_async(file_system.publish_complete_file_if_absent_support(no_follow(), None))?,
        PublishCompleteFileIfAbsentSupport::Supported
    );

    qualify_visibility(&helper)?;
    qualify_destination_race(&helper)?;
    qualify_retained_parent(&helper)?;
    qualify_outcome_unknown(&helper)?;
    Ok(())
}

#[test]
fn deployment_and_backend_refusals_are_explicit() -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let target = directory.path().join("target");
    let missing = local_file_system_for_sibling(directory.path().join(HELPER_BINARY_NAME))?;
    assert_eq!(
        run_async(missing.publish_complete_file_if_absent_support(no_follow(), None))?,
        PublishCompleteFileIfAbsentSupport::Unsupported
    );
    assert_eq!(
        publish(&missing, &target, no_follow(), None)?,
        PublishCompleteFileIfAbsentOutcome::Unsupported
    );

    let unqualified = codex_utils_cargo_bin::cargo_bin(HELPER_BINARY_NAME)?;
    let unqualified_fs = local_file_system_for_sibling(unqualified)?;
    assert_eq!(
        run_async(unqualified_fs.publish_complete_file_if_absent_support(no_follow(), None))?,
        PublishCompleteFileIfAbsentSupport::Unsupported
    );
    assert_eq!(
        publish(&unqualified_fs, &target, no_follow(), None)?,
        PublishCompleteFileIfAbsentOutcome::Unsupported
    );
    let oversized = vec![0_u8; codex_linux_atomic_publication_helper::MAX_CONTENT_LEN + 1];
    let path = PathUri::from_host_native_path(&target)?;
    assert!(matches!(
        run_async(unqualified_fs.publish_complete_file_if_absent(
            &path,
            oversized,
            no_follow(),
            None,
        ))?,
        PublishCompleteFileIfAbsentOutcome::NoMutationFailure { .. }
    ));
    assert_eq!(
        publish(&unqualified_fs, &target, WriteFileOptions::default(), None)?,
        PublishCompleteFileIfAbsentOutcome::Unsupported
    );
    let sandbox = workspace_write_sandbox(directory.path())?;
    assert_eq!(
        publish(&unqualified_fs, &target, no_follow(), Some(&sandbox))?,
        PublishCompleteFileIfAbsentOutcome::Unsupported
    );
    assert!(!target.exists());
    Ok(())
}

#[test]
fn controlled_backend_child() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(CHILD_ROLE_ENV).is_none() {
        return Ok(());
    }
    let helper = PathBuf::from(std::env::var_os(CHILD_HELPER_ENV).ok_or("missing helper")?);
    let target = PathBuf::from(std::env::var_os(CHILD_TARGET_ENV).ok_or("missing target")?);
    let expected = std::env::var(CHILD_EXPECTED_ENV)?;
    let file_system = local_file_system_for_sibling(helper)?;
    let outcome = publish(&file_system, &target, no_follow(), None)?;
    match expected.as_str() {
        "applied" => assert_eq!(outcome, PublishCompleteFileIfAbsentOutcome::Applied),
        "mismatch" => assert_eq!(
            outcome,
            PublishCompleteFileIfAbsentOutcome::ExpectedStateMismatch
        ),
        "unknown" => assert!(matches!(
            outcome,
            PublishCompleteFileIfAbsentOutcome::OutcomeUnknown { .. }
        )),
        value => return Err(format!("unknown expected outcome {value}").into()),
    }
    Ok(())
}

fn qualify_visibility(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let target = directory.path().join("visible");
    let mut backend = ControlledBackend::spawn(helper, &target, "applied")?;
    for expected in [
        Phase::BeforePrivateCreation,
        Phase::PrivateObjectCreated,
        Phase::PartialContentWritten,
        Phase::CompleteContentWritten,
        Phase::BeforePublication,
    ] {
        assert_eq!(backend.event()?, expected);
        assert!(!target.exists());
        backend.resume()?;
    }
    assert_eq!(backend.event()?, Phase::AfterPublication);
    assert_eq!(fs::read(&target)?, CONTENT);
    backend.resume()?;
    assert_eq!(backend.event()?, Phase::BeforeReply);
    backend.resume()?;
    backend.finish()
}

fn qualify_destination_race(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let target = directory.path().join("race");
    let mut backend = ControlledBackend::spawn(helper, &target, "mismatch")?;
    backend.reach(Phase::BeforePublication)?;
    fs::write(&target, b"concurrent writer")?;
    backend.resume()?;
    backend.finish()?;
    assert_eq!(fs::read(target)?, b"concurrent writer");
    Ok(())
}

fn qualify_retained_parent(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let original = directory.path().join("parent");
    let retained = directory.path().join("retained");
    fs::create_dir(&original)?;
    let target = original.join("published");
    let mut backend = ControlledBackend::spawn(helper, &target, "applied")?;
    backend.reach(Phase::BeforePublication)?;
    fs::rename(&original, &retained)?;
    fs::create_dir(&original)?;
    backend.resume()?;
    backend.reach(Phase::BeforeReply)?;
    assert_eq!(fs::read(retained.join("published"))?, CONTENT);
    assert!(!original.join("published").exists());
    backend.resume()?;
    backend.finish()
}

fn qualify_outcome_unknown(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = TempDir::new()?;
    let target = directory.path().join("unknown");
    let mut backend = ControlledBackend::spawn(helper, &target, "unknown")?;
    backend.reach(Phase::AfterPublication)?;
    assert_eq!(fs::read(&target)?, CONTENT);
    let result = unsafe { libc::kill(backend.helper_pid()? as libc::pid_t, libc::SIGKILL) };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    backend.finish()
}

fn local_file_system_for_sibling(helper: PathBuf) -> Result<LocalFileSystem, Box<dyn Error>> {
    let parent = helper.parent().ok_or("helper has no parent")?;
    assert_eq!(helper.file_name(), Some(HELPER_BINARY_NAME.as_ref()));
    let runtime_paths = ExecServerRuntimePaths::new(parent.join("codex"), None)?;
    Ok(LocalFileSystem::with_runtime_paths(runtime_paths))
}

fn publish(
    file_system: &dyn ExecutorFileSystem,
    target: &Path,
    options: WriteFileOptions,
    sandbox: Option<&FileSystemSandboxContext>,
) -> Result<PublishCompleteFileIfAbsentOutcome, Box<dyn Error>> {
    let path = PathUri::from_host_native_path(target)?;
    Ok(run_async(file_system.publish_complete_file_if_absent(
        &path,
        CONTENT.to_vec(),
        options,
        sandbox,
    ))?)
}

fn run_async<T>(
    future: impl std::future::Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(future)
}

fn no_follow() -> WriteFileOptions {
    WriteFileOptions {
        follow_symlinks: false,
    }
}

fn workspace_write_sandbox(root: &Path) -> Result<FileSystemSandboxContext, Box<dyn Error>> {
    let root = AbsolutePathBuf::from_absolute_path(root)?;
    let policy = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry::new(
        FileSystemPath::Path { path: root.into() },
        FileSystemAccessMode::Write,
    )]);
    Ok(FileSystemSandboxContext::from_permission_profile(
        PermissionProfile::from_runtime_permissions(&policy, NetworkSandboxPolicy::Restricted),
    ))
}
