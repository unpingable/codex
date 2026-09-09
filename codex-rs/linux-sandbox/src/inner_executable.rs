//! Re-enter the exact Linux helper image across PID/mount namespace changes.
use std::fs::File;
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
            return Ok(Self { path: named, image: None });
        }
        Ok(Self { path: PathBuf::from(INNER_IMAGE), image: Some(image) })
    }

    pub fn bind_into(self, command: &mut crate::bwrap::BwrapArgs) -> std::io::Result<()> {
        let Some(image) = self.image else {
            return Ok(());
        };
        let separator = command.args.iter().position(|value| value == "--")
            .ok_or_else(|| std::io::Error::other("inner image requires wrapped command"))?;
        // Every actual bwrap profile supplies a private /dev. Do not create a
        // mount target in the host filesystem or depend on an outer PID being
        // visible after --unshare-pid and a new /proc mount.
        if !command.args[..separator].windows(2).any(|pair| pair == ["--dev", "/dev"]) {
            return Err(std::io::Error::other("inner image requires private /dev"));
        }
        command.args.splice(separator..separator, ["--ro-bind-fd".to_string(), image.as_raw_fd().to_string(), INNER_IMAGE.to_string()]);
        // The existing launcher owns inheritable-FD handling and verified
        // legacy-bwrap translation. No fallback to the unopenable memfd name.
        command.preserved_files.push(image);
        Ok(())
    }
}

#[cfg(test)]
#[path = "inner_executable_tests.rs"]
mod tests;
