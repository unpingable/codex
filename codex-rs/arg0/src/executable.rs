use std::path::PathBuf;

/// Resolve this executable for children, including Linux sealed-FD launches.
/// The proc locator is valid only while this process remains alive and does not
/// exec another image. Callers must not persist it across parent exit/PID reuse.
pub(crate) fn current_executable() -> std::io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;

        let locator = PathBuf::from(format!("/proc/{}/exe", std::process::id()));
        let running = std::fs::metadata(&locator)?;
        if let Ok(named) = std::fs::metadata(&executable)
            && (named.dev(), named.ino()) == (running.dev(), running.ino())
        {
            return Ok(executable);
        }
        // current_exe resolves a memfd to a non-reopenable "(deleted)" name.
        // A PID-qualified locator keeps child exec tied to the parent's kernel
        // executable inode; /proc/self/exe would instead name the child image.
        return Ok(locator);
    }
    #[cfg(not(target_os = "linux"))]
    Ok(executable)
}

#[cfg(all(test, target_os = "linux"))]
#[path = "executable_tests.rs"]
mod tests;
