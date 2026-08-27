use std::io;
use std::os::fd::RawFd;

pub(crate) const TEST_CONTROL_FD_ENV: &str = "CODEX_ATOMIC_PUBLICATION_TEST_CONTROL_FD";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum Phase {
    BeforePrivateCreation = 1,
    PrivateObjectCreated = 2,
    PartialContentWritten = 3,
    CompleteContentWritten = 4,
    BeforePublication = 5,
    AfterPublication = 6,
    BeforeReply = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ControlAction {
    Continue,
    Fail,
}

pub(crate) struct Control {
    #[cfg(debug_assertions)]
    stream: Option<std::fs::File>,
}

impl Control {
    pub(crate) fn new() -> io::Result<Self> {
        #[cfg(debug_assertions)]
        {
            use std::os::fd::FromRawFd;

            let stream = match std::env::var(TEST_CONTROL_FD_ENV) {
                Ok(value) => {
                    let fd = value.parse::<RawFd>().map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidInput, "invalid test-control fd")
                    })?;
                    if fd < 3 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "test-control fd overlaps standard I/O",
                        ));
                    }
                    Some(unsafe { std::fs::File::from_raw_fd(fd) })
                }
                Err(std::env::VarError::NotPresent) => None,
                Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidInput, error)),
            };
            Ok(Self { stream })
        }
        #[cfg(not(debug_assertions))]
        Ok(Self {})
    }

    pub(crate) fn active(&self) -> bool {
        #[cfg(debug_assertions)]
        return self.stream.is_some();
        #[cfg(not(debug_assertions))]
        false
    }

    pub(crate) fn checkpoint(
        &mut self,
        phase: Phase,
        private_fd: RawFd,
        content: &[u8],
    ) -> io::Result<ControlAction> {
        #[cfg(debug_assertions)]
        if let Some(stream) = self.stream.as_mut() {
            use std::io::Read;
            use std::io::Write;

            let dumpable = unsafe { libc::prctl(libc::PR_GET_DUMPABLE) };
            let no_new_privs = unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) };
            let mut event = Vec::with_capacity(29);
            event.push(phase as u8);
            event.extend_from_slice(&private_fd.to_be_bytes());
            event.extend_from_slice(&(content.as_ptr() as usize as u64).to_be_bytes());
            event.extend_from_slice(&(content.len() as u64).to_be_bytes());
            event.extend_from_slice(&dumpable.to_be_bytes());
            event.extend_from_slice(&no_new_privs.to_be_bytes());
            stream.write_all(&event)?;
            let mut command = [0_u8; 1];
            stream.read_exact(&mut command)?;
            return match command[0] {
                0 => Ok(ControlAction::Continue),
                1 => Ok(ControlAction::Fail),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid test-control command",
                )),
            };
        }
        Ok(ControlAction::Continue)
    }
}
