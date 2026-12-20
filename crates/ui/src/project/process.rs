//! Synchronous transport for the project worker. Only explicitly requested
//! commands are launched. No shell expansion or editor input is involved.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const CAPTURE: u64 = 1024 * 1024;
const OUTPUT_LIMIT: u64 = 32 * CAPTURE;
const TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug)]
pub(super) struct Output {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    pub code: Option<i32>,
    pub truncated: bool,
}

fn check_length(file: &File) -> Result<u64, String> {
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len > OUTPUT_LIMIT {
        return Err("Command exceeded the 32 MiB output limit.".into());
    }
    Ok(len)
}

fn tail(mut file: File) -> Result<(String, bool), String> {
    let len = check_length(&file)?;
    file.seek(SeekFrom::Start(len.saturating_sub(CAPTURE)))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(CAPTURE)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), len > CAPTURE))
}

fn wait(
    child: &mut Child,
    streams: [&File; 2],
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("Command cancelled.".into());
        }
        if start.elapsed() >= timeout {
            return Err("Command timed out.".into());
        }
        for stream in streams {
            check_length(stream)?;
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(child.id())
        && group > 1
    {
        // SAFETY: process_group(0) made our still-unreaped child the leader
        // of a dedicated group. No pointers cross the syscall boundary.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(super) fn run(
    root: &Path,
    program: &str,
    args: &[String],
    cancel: &AtomicBool,
) -> Result<Output, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Command cancelled.".into());
    }
    // An inherited pipe could block forever if a tool launched a background
    // helper. Private files also allow independent bounded stdout and stderr.
    let capture = || -> std::io::Result<_> {
        let file = tempfile::tempfile()?;
        let writer = file.try_clone()?;
        Ok((file, writer))
    };
    let (out, stdout) = capture().map_err(|e| e.to_string())?;
    let (err, stderr) = capture().map_err(|e| e.to_string())?;
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Cannot start {program}: {e}"))?;
    let status =
        wait(&mut child, [&out, &err], cancel, TIMEOUT).inspect_err(|_| stop(&mut child))?;
    let (stdout, a) = tail(out)?;
    let (stderr, b) = tail(err)?;
    Ok(Output {
        stdout,
        stderr,
        success: status.success(),
        code: status.code(),
        truncated: a || b,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn bounded_capture_keeps_last_bytes_and_rejects_runaway_output() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&vec![b'A'; CAPTURE as usize]).unwrap();
        file.write_all(b"end").unwrap();
        let (text, clipped) = tail(file.try_clone().unwrap()).unwrap();
        assert!(clipped);
        assert_eq!(text.len() as u64, CAPTURE);
        assert!(text.ends_with("end"));
        file.set_len(OUTPUT_LIMIT + 1).unwrap();
        assert!(tail(file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn failure_keeps_both_streams_and_literal_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let command = "printf '%s' \"$1\"; printf problem >&2; exit 7";
        let literal = "file name; $(not-a-command)";
        let args = ["-c", command, "fixture", literal].map(str::to_owned);
        let output = run(dir.path(), "/bin/sh", &args, &AtomicBool::new(false)).unwrap();
        assert!(!output.success);
        assert!(!output.truncated);
        assert_eq!(output.code, Some(7));
        assert_eq!(output.stdout, literal);
        assert_eq!(output.stderr, "problem");
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_and_deadline_stop_and_reap_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(true);
        assert!(
            run(dir.path(), "must-not-launch", &[], &cancel)
                .unwrap_err()
                .contains("cancelled")
        );
        for cancelled in [true, false] {
            let mut child = Command::new("/bin/sleep");
            std::os::unix::process::CommandExt::process_group(&mut child, 0);
            let mut child = child.arg("15").spawn().unwrap();
            let file = tempfile::tempfile().unwrap();
            cancel.store(cancelled, Ordering::Release);
            let error = wait(&mut child, [&file, &file], &cancel, Duration::ZERO)
                .inspect_err(|_| stop(&mut child))
                .unwrap_err();
            assert!(error.contains(if cancelled { "cancelled" } else { "timed out" }));
            assert!(!child.try_wait().unwrap().unwrap().success());
        }
    }
}
