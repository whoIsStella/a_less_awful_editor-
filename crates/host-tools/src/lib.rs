//! Limits for explicit, trusted host tools. Call from a background executor.
pub mod formatting;
pub mod sandbox;
#[cfg(windows)]
mod windows;

use std::{
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
/// Attach long-lived language and debugging tools to a private Windows job.
/// The supervisor must hold the handle until the peer exits. Closing the last
/// handle also terminates helpers that still hold the peer's pipes open.
#[cfg(windows)]
pub fn spawn_peer(
    command: &mut Command,
) -> std::io::Result<(std::process::Child, std::os::windows::io::OwnedHandle)> {
    windows::spawn(command, false)
}

pub fn restrict(command: &mut Command) {
    #[cfg(not(unix))]
    let _ = command;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        unsafe {
            command.pre_exec(|| {
                for (resource, limit) in [
                    (libc::RLIMIT_CPU, 5),
                    // Darwin aliases RLIMIT_AS to its resident-set limit.
                    #[cfg(target_os = "linux")]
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
pub fn wait(
    command: &mut Command,
    cancel: &AtomicBool,
) -> Result<std::process::ExitStatus, String> {
    wait_with_timeout(command, cancel, Duration::from_secs(10))
}
pub fn wait_with_timeout(
    command: &mut Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Compilation cancelled; no preview changed.".into());
    }
    let executable = command.get_program().to_string_lossy().into_owned();
    let explain = |error| format!("Could not start {executable}: {error}");
    #[cfg(not(windows))]
    let mut child = command.spawn().map_err(explain)?;
    #[cfg(windows)]
    let (mut child, _job) = windows::spawn(command, true).map_err(explain)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    // Run the same fixture binary on every platform. Only the child receives
    // the sleep marker, so a regular pass through the test suite does no work.
    #[test]
    fn sleeping_fixture() {
        if std::env::var_os("ALE_HOST_TEST_SLEEP").is_some() {
            std::thread::sleep(Duration::from_secs(15));
        }
    }

    #[test]
    fn timeout_stops_a_running_tool_and_cancel_prevents_launch() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tests::sleeping_fixture"])
            .env("ALE_HOST_TEST_SLEEP", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        restrict(&mut command);
        let cancel = AtomicBool::new(true);
        assert!(
            wait(&mut command, &cancel)
                .unwrap_err()
                .contains("cancelled")
        );
        cancel.store(false, Ordering::Relaxed);
        let error = wait_with_timeout(&mut command, &cancel, Duration::from_millis(250))
            .expect_err("sleep should time out");
        assert!(error.contains("timeout"), "{error}");
    }
}
