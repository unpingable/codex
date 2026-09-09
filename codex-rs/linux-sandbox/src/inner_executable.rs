//! Re-enter the exact Linux helper image across PID/mount namespace changes.
use std::fs::File;
use std::io::Seek;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

const INNER_IMAGE: &str = "/dev/codex-inner-executable";

pub(crate) struct InnerExecutable {
    pub path: PathBuf,
    image: Option<File>,
}

impl InnerExecutable {
    pub fn resolve() -> std::io::Result<Self> {
        let named = std::env::current_exe()?;
        let image = File::open("/proc/self/exe")?;
        let running = image.metadata()?;
        if !running.is_file() {
            return Err(std::io::Error::other("current helper image is not regular"));
        }
        if let Ok(metadata) = std::fs::metadata(&named)
            && (metadata.dev(), metadata.ino()) == (running.dev(), running.ino())
        {
            return Ok(Self {
                path: named,
                image: None,
            });
        }
        Ok(Self {
            path: PathBuf::from(INNER_IMAGE),
            image: Some(image),
        })
    }

    pub fn bind_into(self, command: &mut crate::bwrap::BwrapArgs) -> std::io::Result<()> {
        let Some(mut image) = self.image else {
            return Ok(());
        };
        if !image.metadata()?.is_file() {
            return Err(std::io::Error::other(
                "anonymous helper image is not regular",
            ));
        }
        // The fallback copies bytes, not inode identity. Require the captured
        // image to be immutable for the entire copy, including its length.
        // SAFETY: image owns a live descriptor; F_GET_SEALS takes no pointer.
        let seals = unsafe { libc::fcntl(image.as_raw_fd(), libc::F_GET_SEALS) };
        let required = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK;
        if seals < 0 || seals & required != required {
            return Err(std::io::Error::other(
                "anonymous helper image requires write/grow/shrink seals",
            ));
        }
        image.rewind()?;
        let separator = command
            .args
            .iter()
            .position(|value| value == "--")
            .ok_or_else(|| std::io::Error::other("inner image requires wrapped command"))?;
        // Every actual bwrap profile supplies a private /dev. Do not create a
        // mount target in the host filesystem or depend on an outer PID being
        // visible after --unshare-pid and a new /proc mount.
        if !command.args[..separator]
            .windows(2)
            .any(|pair| pair == ["--dev", "/dev"])
        {
            return Err(std::io::Error::other("inner image requires private /dev"));
        }
        command.args.splice(
            separator..separator,
            [
                "--perms".to_string(),
                "0555".to_string(),
                "--ro-bind-data".to_string(),
                image.as_raw_fd().to_string(),
                INNER_IMAGE.to_string(),
            ],
        );
        // Bubblewrap copies the sealed bytes to private storage, then mounts
        // them read-only and removes the backing pathname. Unlike fd binds,
        // this never realpaths the unopenable memfd name. The existing launcher
        // retains the descriptor until bubblewrap consumes it; inode-verifying
        // bind translation is intentionally inapplicable to this byte copy.
        command.preserved_files.push(image);
        Ok(())
    }
}

#[cfg(test)]
#[path = "inner_executable_tests.rs"]
mod tests;
