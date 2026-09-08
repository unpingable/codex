//! Executable snapshot for the bounded Linux NQ replayer boundary.
//! Installed runtime libraries remain trusted. The admitted ELF bytes, unlike
//! their former pathname, cannot change between digest check and execution.
use crate::evidence::EvidenceError;
use sha2::Digest;
use sha2::Sha256;
use std::fs::File;
use std::fs::OpenOptions;
use std::io::Read;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::fd::FromRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;

pub(crate) struct PinnedReplayer {
    file: File,
}
impl PinnedReplayer {
    pub(crate) fn snapshot(path: &Path, expected: &str) -> Result<Self, EvidenceError> {
        let fail = |e: std::io::Error| EvidenceError::new(format!("NQ replayer snapshot: {e}"));
        if !path.is_absolute() {
            return Err(EvidenceError::new(
                "NQ replayer must be explicitly absolute".into(),
            ));
        }
        let mut bytes = Vec::new();
        let source = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)
            .map_err(fail)?;
        let metadata = source.metadata().map_err(fail)?;
        if !metadata.is_file() || metadata.len() > 512 * 1024 * 1024 {
            return Err(EvidenceError::new(
                "NQ replayer must be a bounded regular file".into(),
            ));
        }
        source
            .take(512 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(fail)?;
        if bytes.len() > 512 * 1024 * 1024
            || !bytes.starts_with(b"\x7fELF")
            || format!("sha256:{:x}", Sha256::digest(&bytes)) != expected
        {
            return Err(EvidenceError::new(
                "NQ replayer must be an exact bounded pinned ELF".into(),
            ));
        }
        #[cfg(target_os = "linux")]
        {
            // SAFETY: constant NUL-terminated name, no borrowed descriptor.
            let fd = unsafe {
                libc::memfd_create(
                    c"codex-nq-replayer".as_ptr(),
                    libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
                )
            };
            if fd < 0 {
                return Err(fail(std::io::Error::last_os_error()));
            }
            // SAFETY: fresh descriptor ownership transfers exactly once.
            let mut file = unsafe { File::from_raw_fd(fd) };
            file.write_all(&bytes).map_err(fail)?;
            // SAFETY: fd remains owned and open; fixed supported seals.
            if unsafe {
                libc::fcntl(
                    fd,
                    libc::F_ADD_SEALS,
                    libc::F_SEAL_WRITE
                        | libc::F_SEAL_GROW
                        | libc::F_SEAL_SHRINK
                        | libc::F_SEAL_SEAL,
                )
            } < 0
            {
                return Err(fail(std::io::Error::last_os_error()));
            }
            Ok(Self { file })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(EvidenceError::new(
                "NQ executable snapshot is currently qualified for Linux only".into(),
            ))
        }
    }
    pub(crate) fn path(&self) -> PathBuf {
        format!("/proc/self/fd/{}", self.file.as_raw_fd()).into()
    }
}

#[cfg(test)]
#[path = "nq_replayer_tests.rs"]
mod tests;
