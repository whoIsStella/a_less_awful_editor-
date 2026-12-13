//! Limits for explicit, trusted host tools. Call from a background executor.
use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
pub(crate) fn restrict(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        unsafe {
            command.pre_exec(|| {
                for (resource, limit) in [
                    (libc::RLIMIT_CPU, 5),
                    (libc::RLIMIT_AS, 1024 * 1024 * 1024),
                    (libc::RLIMIT_FSIZE, 2 * 1024 * 1024),
                    (libc::RLIMIT_CORE, 0),
                    (libc::RLIMIT_NOFILE, 64),
                ] {
                    let bound = libc::rlimit {
                        rlim_cur: limit,
                        rlim_max: limit,
                    };
                    if libc::setrlimit(resource, &bound) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
}
pub(crate) fn wait(
    command: &mut Command,
    cancel: &AtomicBool,
) -> Result<std::process::ExitStatus, String> {
    wait_with_timeout(command, cancel, Duration::from_secs(10))
}
pub(crate) fn wait_with_timeout(
    command: &mut Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Compilation cancelled; no preview changed.".into());
    }
    let mut child = command.spawn().map_err(|e| {
        format!(
            "Could not start {}: {e}",
            command.get_program().to_string_lossy()
        )
    })?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) if start.elapsed() < timeout && !cancel.load(Ordering::Relaxed) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            other => {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break Err(if cancel.load(Ordering::Relaxed) {
                    "Compilation cancelled; no preview changed.".into()
                } else {
                    format!("Tool stopped after timeout/wait failure: {other:?}")
                });
            }
        }
    }
}
