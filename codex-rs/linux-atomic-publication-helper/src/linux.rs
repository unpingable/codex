use crate::FailureReason;
use crate::PublishCompleteFileIfAbsentRequest;
use crate::helper::failure;
use crate::protocol::WireResult;
use crate::test_control::Control;
use crate::test_control::ControlAction;
use crate::test_control::Phase;
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Component;

const CAP_DAC_READ_SEARCH: u32 = 2;
const CAP_SETPCAP: u32 = 8;
const CAPABILITY_VERSION_3: u32 = 0x2008_0522;

#[repr(C)]
struct CapabilityHeader {
    version: u32,
    pid: i32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct CapabilityData {
    effective: u32,
    permitted: u32,
    inheritable: u32,
}

pub(crate) fn establish_required_state() -> io::Result<()> {
    if unsafe { libc::getuid() } == 0
        || unsafe { libc::getuid() } != unsafe { libc::geteuid() }
        || unsafe { libc::getgid() } != unsafe { libc::getegid() }
    {
        return Err(permission("helper requires one non-root invoking UID/GID"));
    }
    let data = capabilities()?;
    let effective = combine(data[0].effective, data[1].effective);
    let permitted = combine(data[0].permitted, data[1].permitted);
    let inheritable = combine(data[0].inheritable, data[1].inheritable);
    let required = bit(CAP_DAC_READ_SEARCH);
    let bootstrap = required | bit(CAP_SETPCAP);
    let bounding = bounding_mask()?;
    if inheritable != 0 || ambient_mask()? != 0 {
        return Err(permission(
            "helper rejects inheritable or ambient capabilities",
        ));
    }
    if effective == bootstrap && permitted == bootstrap {
        drop_bounding_capabilities()?;
        set_capabilities(required)?;
    } else if effective != required || permitted != required || bounding != required {
        return Err(permission(
            "helper privilege state is not the exact bootstrap or final state",
        ));
    }
    set_no_new_privileges()?;
    let final_data = capabilities()?;
    if combine(final_data[0].effective, final_data[1].effective) != required
        || combine(final_data[0].permitted, final_data[1].permitted) != required
        || combine(final_data[0].inheritable, final_data[1].inheritable) != 0
        || bounding_mask()? != required
        || ambient_mask()? != 0
        || unsafe { libc::prctl(libc::PR_GET_DUMPABLE) } != 0
        || unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) } != 1
    {
        return Err(permission(
            "helper failed to establish the exact final privilege state",
        ));
    }
    Ok(())
}

pub(crate) fn publish(
    request: &PublishCompleteFileIfAbsentRequest,
    control: &mut Control,
) -> io::Result<WireResult> {
    let (parent, basename) = match open_parent(request) {
        Ok(value) => value,
        Err(error) => {
            return Ok(WireResult::NoMutationFailure(failure(
                crate::TARGET_RESOLUTION_FAILED_REASON,
                &error,
            )));
        }
    };
    if let Some(result) = checkpoint(
        control,
        Phase::BeforePrivateCreation,
        /*private_fd*/ -1,
        &request.content,
    ) {
        return Ok(result);
    }
    let dot = c".";
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            dot.as_ptr(),
            libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC,
            0o666,
        )
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        let reason = failure("O_TMPFILE creation failed", &error);
        return Ok(if unsupported_errno(error.raw_os_error()) {
            WireResult::Unsupported(reason)
        } else {
            WireResult::NoMutationFailure(reason)
        });
    }
    let mut private = unsafe { File::from_raw_fd(fd) };
    if let Some(result) = checkpoint(control, Phase::PrivateObjectCreated, fd, &request.content) {
        return Ok(result);
    }
    let split = if control.active() {
        request.content.len() / 2
    } else {
        request.content.len()
    };
    if let Err(error) = private.write_all(&request.content[..split]) {
        return Ok(WireResult::NoMutationFailure(failure(
            "private write failed",
            &error,
        )));
    }
    if let Some(result) = checkpoint(control, Phase::PartialContentWritten, fd, &request.content) {
        return Ok(result);
    }
    if let Err(error) = private.write_all(&request.content[split..]) {
        return Ok(WireResult::NoMutationFailure(failure(
            "private write failed",
            &error,
        )));
    }
    match private.metadata() {
        Ok(metadata) if metadata.len() == request.content.len() as u64 => {}
        Ok(_) => {
            return Ok(WireResult::NoMutationFailure(FailureReason {
                message: "private file length verification failed".to_string(),
                errno: None,
            }));
        }
        Err(error) => {
            return Ok(WireResult::NoMutationFailure(failure(
                "private file length verification failed",
                &error,
            )));
        }
    }
    if let Some(result) = checkpoint(control, Phase::CompleteContentWritten, fd, &request.content) {
        return Ok(result);
    }
    if let Some(result) = checkpoint(control, Phase::BeforePublication, fd, &request.content) {
        return Ok(result);
    }
    let linked = unsafe {
        libc::linkat(
            fd,
            c"".as_ptr(),
            parent.as_raw_fd(),
            basename.as_ptr(),
            libc::AT_EMPTY_PATH,
        )
    };
    if linked != 0 {
        let error = io::Error::last_os_error();
        return Ok(match error.raw_os_error() {
            Some(libc::EEXIST) => WireResult::ExpectedStateMismatch,
            errno if unsupported_errno(errno) || errno == Some(libc::EPERM) => {
                WireResult::Unsupported(failure(
                    "direct O_TMPFILE publication is unsupported",
                    &error,
                ))
            }
            _ => {
                WireResult::NoMutationFailure(failure("publication failed before mutation", &error))
            }
        });
    }
    postpublication_checkpoint(control, Phase::AfterPublication, fd, &request.content)?;
    postpublication_checkpoint(control, Phase::BeforeReply, fd, &request.content)?;
    Ok(WireResult::Applied)
}

fn open_parent(request: &PublishCompleteFileIfAbsentRequest) -> io::Result<(File, CString)> {
    if !request.target.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target must be absolute",
        ));
    }
    let mut names = Vec::new();
    for component in request.target.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => names.push(CString::new(name.as_bytes())?),
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "target must be normalized",
                ));
            }
        }
    }
    let basename = names.pop().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "target must name a directory entry",
        )
    })?;
    let root_fd = unsafe {
        libc::open(
            c"/".as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut directory = unsafe { File::from_raw_fd(root_fd) };
    for name in names {
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        directory = unsafe { File::from_raw_fd(fd) };
    }
    Ok((directory, basename))
}

fn checkpoint(
    control: &mut Control,
    phase: Phase,
    private_fd: i32,
    content: &[u8],
) -> Option<WireResult> {
    match control.checkpoint(phase, private_fd, content) {
        Ok(ControlAction::Continue) => None,
        Ok(ControlAction::Fail) => Some(WireResult::NoMutationFailure(FailureReason {
            message: format!("injected failure at {phase:?}"),
            errno: None,
        })),
        Err(error) => Some(WireResult::NoMutationFailure(failure(
            "test control ended before publication",
            &error,
        ))),
    }
}

fn postpublication_checkpoint(
    control: &mut Control,
    phase: Phase,
    private_fd: i32,
    content: &[u8],
) -> io::Result<()> {
    match control.checkpoint(phase, private_fd, content)? {
        ControlAction::Continue => Ok(()),
        ControlAction::Fail => Err(io::Error::other(format!(
            "injected postpublication loss at {phase:?}"
        ))),
    }
}

fn capabilities() -> io::Result<[CapabilityData; 2]> {
    let mut header = CapabilityHeader {
        version: CAPABILITY_VERSION_3,
        pid: 0,
    };
    let mut data = [CapabilityData::default(); 2];
    let result = unsafe { libc::syscall(libc::SYS_capget, &mut header, data.as_mut_ptr()) };
    if result == 0 {
        Ok(data)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn set_capabilities(mask: u64) -> io::Result<()> {
    let mut header = CapabilityHeader {
        version: CAPABILITY_VERSION_3,
        pid: 0,
    };
    let mut data = [
        CapabilityData {
            effective: mask as u32,
            permitted: mask as u32,
            inheritable: 0,
        },
        CapabilityData {
            effective: (mask >> 32) as u32,
            permitted: (mask >> 32) as u32,
            inheritable: 0,
        },
    ];
    let result = unsafe { libc::syscall(libc::SYS_capset, &mut header, data.as_mut_ptr()) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn drop_bounding_capabilities() -> io::Result<()> {
    for capability in 0..64_u32 {
        let present = unsafe { libc::prctl(libc::PR_CAPBSET_READ, capability, 0, 0, 0) };
        if present < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(io::Error::last_os_error());
        }
        if present == 1
            && capability != CAP_DAC_READ_SEARCH
            && unsafe { libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) } != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn bounding_mask() -> io::Result<u64> {
    let mut mask = 0_u64;
    for capability in 0..64_u32 {
        let value = unsafe { libc::prctl(libc::PR_CAPBSET_READ, capability, 0, 0, 0) };
        if value < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(io::Error::last_os_error());
        }
        if value == 1 {
            mask |= bit(capability);
        }
    }
    Ok(mask)
}

fn ambient_mask() -> io::Result<u64> {
    let mut mask = 0_u64;
    for capability in 0..64_u32 {
        let value = unsafe {
            libc::prctl(
                libc::PR_CAP_AMBIENT,
                libc::PR_CAP_AMBIENT_IS_SET,
                capability,
                0,
                0,
            )
        };
        if value < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(io::Error::last_os_error());
        }
        if value == 1 {
            mask |= bit(capability);
        }
    }
    Ok(mask)
}

fn set_no_new_privileges() -> io::Result<()> {
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn combine(low: u32, high: u32) -> u64 {
    u64::from(low) | (u64::from(high) << 32)
}

fn bit(capability: u32) -> u64 {
    1_u64 << capability
}

fn permission(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn unsupported_errno(errno: Option<i32>) -> bool {
    matches!(errno, Some(value) if value == libc::EOPNOTSUPP || value == libc::EINVAL || value == libc::ENOSYS)
}
