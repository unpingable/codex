use super::PublishCompleteFileIfAbsentRequest;
use super::PublishCompleteFileIfAbsentResult;
use super::caller;
use super::caller::LossKnowledge;
use super::protocol;
use super::protocol::Handshake;
use super::protocol::WireResponse;
use super::protocol::WireResult;
use super::test_control::Phase;
use super::test_control::TEST_CONTROL_FD_ENV;
use pretty_assertions::assert_eq;
use std::error::Error;
use std::fs::OpenOptions;
use std::io::Read;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::ChildStdout;
use std::process::Command;
use std::process::Stdio;

const QUALIFIED_HELPER_ENV: &str = "CODEX_ATOMIC_PUBLICATION_QUALIFIED_HELPER";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Event {
    phase: Phase,
    private_fd: i32,
    content_address: u64,
    content_len: u64,
    dumpable: i32,
    no_new_privs: i32,
}

struct ControlledHelper {
    child: Child,
    stdout: ChildStdout,
    control: UnixStream,
    operation_id: String,
}

impl ControlledHelper {
    fn spawn(
        helper: &Path,
        operation_id: &str,
        target: PathBuf,
        content: Vec<u8>,
    ) -> Result<Self, Box<dyn Error>> {
        let (control, child_control) = UnixStream::pair()?;
        let child_fd = child_control.as_raw_fd();
        let flags = unsafe { libc::fcntl(child_fd, libc::F_GETFD) };
        if flags < 0
            || unsafe { libc::fcntl(child_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut child = Command::new(helper)
            .env(TEST_CONTROL_FD_ENV, child_fd.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        drop(child_control);
        let mut stdout = child.stdout.take().ok_or("missing helper stdout")?;
        assert_eq!(protocol::read_handshake(&mut stdout)?, Handshake::Ready);
        let request = PublishCompleteFileIfAbsentRequest {
            operation_id: operation_id.to_string(),
            target,
            content,
        };
        let frame = protocol::encode_request(&request)?;
        child
            .stdin
            .take()
            .ok_or("missing helper stdin")?
            .write_all(&frame)?;
        Ok(Self {
            child,
            stdout,
            control,
            operation_id: operation_id.to_string(),
        })
    }

    fn event(&mut self) -> Result<Event, Box<dyn Error>> {
        let mut bytes = [0_u8; 29];
        self.control.read_exact(&mut bytes)?;
        let phase = match bytes[0] {
            1 => Phase::BeforePrivateCreation,
            2 => Phase::PrivateObjectCreated,
            3 => Phase::PartialContentWritten,
            4 => Phase::CompleteContentWritten,
            5 => Phase::BeforePublication,
            6 => Phase::AfterPublication,
            7 => Phase::BeforeReply,
            _ => return Err("unknown control phase".into()),
        };
        Ok(Event {
            phase,
            private_fd: i32::from_be_bytes(bytes[1..5].try_into()?),
            content_address: u64::from_be_bytes(bytes[5..13].try_into()?),
            content_len: u64::from_be_bytes(bytes[13..21].try_into()?),
            dumpable: i32::from_be_bytes(bytes[21..25].try_into()?),
            no_new_privs: i32::from_be_bytes(bytes[25..29].try_into()?),
        })
    }

    fn reach(&mut self, phase: Phase) -> Result<Event, Box<dyn Error>> {
        loop {
            let event = self.event()?;
            if event.phase == phase {
                return Ok(event);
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

    fn finish(mut self) -> Result<WireResponse, Box<dyn Error>> {
        let response = protocol::read_response(&mut self.stdout)?;
        let output = self.child.wait_with_output()?;
        assert!(
            output.status.success(),
            "helper failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(response.operation_id, self.operation_id);
        Ok(response)
    }

    fn kill(mut self, phase: Phase) -> Result<PublishCompleteFileIfAbsentResult, Box<dyn Error>> {
        self.child.kill()?;
        let _ = self.child.wait()?;
        assert!(protocol::read_response(&mut self.stdout).is_err());
        Ok(caller::classify_transport_loss(LossKnowledge::Observed(
            phase,
        )))
    }
}

#[test]
fn executable_qualification_matrix() -> Result<(), Box<dyn Error>> {
    let Some(helper) = std::env::var_os(QUALIFIED_HELPER_ENV).map(PathBuf::from) else {
        eprintln!("skipping privileged qualification; {QUALIFIED_HELPER_ENV} is not set");
        return Ok(());
    };
    qualify_visibility_privileges_and_custody(&helper)?;
    qualify_destination_race(&helper)?;
    qualify_retained_parent(&helper)?;
    qualify_helper_death_and_cleanup(&helper)?;
    qualify_known_write_failure_and_unsupported(&helper)?;
    Ok(())
}

fn qualify_visibility_privileges_and_custody(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("published");
    let content = b"the complete prepared content".to_vec();
    let mut process = ControlledHelper::spawn(
        helper,
        "visibility-custody",
        target.clone(),
        content.clone(),
    )?;
    let before = process.event()?;
    assert_eq!(before.phase, Phase::BeforePrivateCreation);
    assert_eq!((before.dumpable, before.no_new_privs), (0, 1));
    assert_final_process_state(process.child.id())?;
    assert!(!target.exists());
    process.resume()?;
    assert_eq!(process.event()?.phase, Phase::PrivateObjectCreated);
    assert!(!target.exists());
    process.resume()?;
    assert_eq!(process.event()?.phase, Phase::PartialContentWritten);
    assert!(!target.exists());
    process.resume()?;
    let complete = process.event()?;
    assert_eq!(complete.phase, Phase::CompleteContentWritten);
    assert_eq!(complete.content_len, content.len() as u64);
    assert!(!target.exists());
    assert_same_uid_attacks_denied(process.child.id(), complete)?;
    process.resume()?;
    assert_eq!(process.event()?.phase, Phase::BeforePublication);
    assert!(!target.exists());
    process.resume()?;
    assert_eq!(process.event()?.phase, Phase::AfterPublication);
    assert_eq!(std::fs::read(&target)?, content);
    process.resume()?;
    assert_eq!(process.event()?.phase, Phase::BeforeReply);
    process.resume()?;
    assert_eq!(
        process.finish()?,
        WireResponse {
            operation_id: "visibility-custody".to_string(),
            result: WireResult::Applied,
        }
    );
    let metadata = std::fs::metadata(&target)?;
    assert_eq!(
        (metadata.uid(), metadata.gid()),
        (unsafe { libc::getuid() }, unsafe { libc::getgid() })
    );
    let self_status = std::fs::read_to_string("/proc/self/status")?;
    let umask = u32::from_str_radix(status_value(&self_status, "Umask")?, 8)?;
    assert_eq!(metadata.mode() & 0o777, 0o666 & !umask);
    Ok(())
}

fn qualify_destination_race(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("target");
    let mut process = ControlledHelper::spawn(
        helper,
        "destination-race",
        target.clone(),
        b"private B".to_vec(),
    )?;
    assert_eq!(
        process.reach(Phase::BeforePublication)?.phase,
        Phase::BeforePublication
    );
    std::fs::write(&target, b"concurrent C")?;
    process.resume()?;
    assert_eq!(process.finish()?.result, WireResult::ExpectedStateMismatch);
    assert_eq!(std::fs::read(&target)?, b"concurrent C");
    assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);
    Ok(())
}

fn qualify_retained_parent(helper: &Path) -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    let original = root.path().join("parent");
    let retained = root.path().join("retained-parent");
    std::fs::create_dir(&original)?;
    let target = original.join("target");
    let mut process = ControlledHelper::spawn(
        helper,
        "retained-parent",
        target.clone(),
        b"retained object".to_vec(),
    )?;
    assert_eq!(process.event()?.phase, Phase::BeforePrivateCreation);
    std::fs::rename(&original, &retained)?;
    std::fs::create_dir(&original)?;
    process.resume()?;
    assert_eq!(process.reach(Phase::BeforeReply)?.phase, Phase::BeforeReply);
    process.resume()?;
    assert_eq!(process.finish()?.result, WireResult::Applied);
    assert_eq!(std::fs::read(retained.join("target"))?, b"retained object");
    assert!(!target.exists());
    Ok(())
}

fn qualify_helper_death_and_cleanup(helper: &Path) -> Result<(), Box<dyn Error>> {
    let cases = [
        (Phase::BeforePrivateCreation, false),
        (Phase::PartialContentWritten, false),
        (Phase::CompleteContentWritten, false),
        (Phase::AfterPublication, true),
    ];
    for (phase, published) in cases {
        let directory = tempfile::tempdir()?;
        let target = directory.path().join("target");
        let content = format!("death at {phase:?}").into_bytes();
        let mut process = ControlledHelper::spawn(
            helper,
            &format!("death-{phase:?}"),
            target.clone(),
            content.clone(),
        )?;
        assert_eq!(process.reach(phase)?.phase, phase);
        assert_eq!(target.exists(), published);
        let result = process.kill(phase)?;
        if published {
            assert!(matches!(
                result,
                PublishCompleteFileIfAbsentResult::OutcomeUnknown { .. }
            ));
            assert_eq!(std::fs::read(&target)?, content);
        } else {
            assert!(matches!(
                result,
                PublishCompleteFileIfAbsentResult::NoMutationFailure { .. }
            ));
            assert!(!target.exists());
            assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);
        }
    }
    Ok(())
}

fn qualify_known_write_failure_and_unsupported(helper: &Path) -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let target = directory.path().join("target");
    let mut process = ControlledHelper::spawn(
        helper,
        "private-write-failure",
        target.clone(),
        b"private bytes".to_vec(),
    )?;
    assert_eq!(
        process.reach(Phase::PartialContentWritten)?.phase,
        Phase::PartialContentWritten
    );
    process.inject_failure()?;
    assert!(matches!(
        process.finish()?.result,
        WireResult::NoMutationFailure(_)
    ));
    assert!(!target.exists());
    assert_eq!(std::fs::read_dir(directory.path())?.count(), 0);

    let symlink_root = tempfile::tempdir()?;
    let actual_parent = symlink_root.path().join("actual");
    let symlink_parent = symlink_root.path().join("symlink");
    std::fs::create_dir(&actual_parent)?;
    std::os::unix::fs::symlink(&actual_parent, &symlink_parent)?;
    let result = super::publish_complete_file_if_absent(
        helper,
        &PublishCompleteFileIfAbsentRequest {
            operation_id: "symlink-parent".to_string(),
            target: symlink_parent.join("target"),
            content: b"must not publish".to_vec(),
        },
    );
    assert!(matches!(
        result,
        PublishCompleteFileIfAbsentResult::NoMutationFailure { .. }
    ));
    assert!(!actual_parent.join("target").exists());

    let result = super::publish_complete_file_if_absent(
        helper,
        &PublishCompleteFileIfAbsentRequest {
            operation_id: "unsupported-mqueuefs".to_string(),
            target: "/dev/mqueue/codex-atomic-publication-target".into(),
            content: b"content".to_vec(),
        },
    );
    assert!(
        matches!(
            result,
            PublishCompleteFileIfAbsentResult::Unsupported { .. }
        ),
        "unexpected unsupported-filesystem result: {result:?}"
    );
    Ok(())
}

fn assert_final_process_state(pid: u32) -> Result<(), Box<dyn Error>> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    assert_eq!(
        status_value(&status, "Uid")?,
        format!("{uid}\t{uid}\t{uid}\t{uid}")
    );
    assert_eq!(
        status_value(&status, "Gid")?,
        format!("{gid}\t{gid}\t{gid}\t{gid}")
    );
    for (name, expected) in [
        ("CapInh", 0_u64),
        ("CapPrm", 4),
        ("CapEff", 4),
        ("CapBnd", 4),
        ("CapAmb", 0),
    ] {
        assert_eq!(
            u64::from_str_radix(status_value(&status, name)?, 16)?,
            expected
        );
    }
    assert_eq!(status_value(&status, "NoNewPrivs")?, "1");
    Ok(())
}

fn status_value<'a>(status: &'a str, name: &str) -> std::io::Result<&'a str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{name}:")))
        .map(str::trim)
        .ok_or_else(|| std::io::Error::other(format!("missing /proc status field {name}")))
}

fn assert_same_uid_attacks_denied(pid: u32, event: Event) -> Result<(), Box<dyn Error>> {
    let proc_fd = format!("/proc/{pid}/fd/{}", event.private_fd);
    assert!(std::fs::File::open(&proc_fd).is_err());
    assert!(OpenOptions::new().write(true).open(&proc_fd).is_err());

    let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
    if pidfd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let duplicate = unsafe { libc::syscall(libc::SYS_pidfd_getfd, pidfd, event.private_fd, 0) };
    let duplicate_error = std::io::Error::last_os_error();
    unsafe { libc::close(pidfd) };
    assert_eq!(duplicate, -1, "pidfd_getfd unexpectedly succeeded");
    assert_eq!(duplicate_error.raw_os_error(), Some(libc::EPERM));

    let attached = unsafe { libc::ptrace(libc::PTRACE_ATTACH, pid as libc::pid_t, 0, 0) };
    if attached == 0 {
        unsafe { libc::ptrace(libc::PTRACE_DETACH, pid as libc::pid_t, 0, 0) };
        return Err("ptrace unexpectedly succeeded".into());
    }
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );

    let mut replacement = [b'X'];
    let local = libc::iovec {
        iov_base: replacement.as_mut_ptr().cast(),
        iov_len: replacement.len(),
    };
    let remote = libc::iovec {
        iov_base: event.content_address as usize as *mut libc::c_void,
        iov_len: replacement.len(),
    };
    let written = unsafe { libc::process_vm_writev(pid as libc::pid_t, &local, 1, &remote, 1, 0) };
    assert_eq!(written, -1, "process_vm_writev unexpectedly succeeded");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );
    Ok(())
}
