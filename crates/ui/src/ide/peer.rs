//! DAP and LSP both use Content-Length framed JSON over stdio. Neither
//! the editor nor a blocked pipe owns the child process watchdog.
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::Duration,
};
const FRAME: usize = 8 * 1024 * 1024;

fn read_message(input: &mut impl BufRead) -> Result<Value, String> {
    let mut length = None;
    let mut budget = 8192;
    loop {
        let mut line = String::new();
        let n = input
            .by_ref()
            .take(budget)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("Tool disconnected or sent an invalid header.".into());
        }
        budget -= n as u64;
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((key, val)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            if length.is_some() {
                return Err("Repeated frame length".into());
            }
            let digits = val.trim();
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Invalid frame length".into());
            }
            length = Some(
                digits
                    .parse::<usize>()
                    .map_err(|_| "Invalid frame length")?,
            );
        }
    }
    let mut bytes = vec![
        0;
        length
            .filter(|n| *n > 0 && *n <= FRAME)
            .ok_or("Invalid or oversized protocol message")?
    ];
    input.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn write_message(out: &mut impl Write, message: Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&message)?;
    write!(out, "Content-Length: {}\r\n\r\n", bytes.len())?;
    out.write_all(&bytes)?;
    out.flush()
}

/// Only absolute paths can override tools. Do not resolve a relative PATH
/// entry against a project folder.
pub(super) fn executable(key: &str, name: &str) -> Result<PathBuf, String> {
    let usable = |p: &Path| {
        if !p.is_absolute() || !p.is_file() {
            return false;
        }
        // Never execute a .cmd/.bat shim via cmd.exe with project arguments.
        !cfg!(windows) || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    };
    if let Some(value) = std::env::var_os(key) {
        let p = PathBuf::from(value);
        return usable(&p)
            .then_some(p)
            .ok_or_else(|| format!("Set {key} to an absolute path to {name}."));
    }
    let mut dirs = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    dirs.extend(
        (14..=24)
            .rev()
            .map(|v| PathBuf::from(format!("/usr/lib/llvm-{v}/bin"))),
    );
    for dir in dirs {
        let file = dir.join(name);
        #[cfg(windows)]
        let file = file.with_extension("exe");
        if usable(&file) {
            return Ok(file);
        }
    }
    Err(format!("Install {name} or set {key} to its absolute path."))
}

pub(super) struct Peer {
    outgoing: SyncSender<Value>,
    incoming: Receiver<Result<Value, String>>,
    _lifetime: mpsc::Sender<()>,
    // Dropped after both queues and the lifetime signal have been released.
    cleanup: Supervisor,
}
struct Supervisor {
    join: Option<thread::JoinHandle<()>>,
    wait: bool,
}
impl Drop for Supervisor {
    fn drop(&mut self) {
        if self.wait
            && let Some(handle) = self.join.take()
        {
            let _ = handle.join();
        }
    }
}
impl Peer {
    pub fn start(program: PathBuf, args: Vec<String>, directory: &Path) -> Self {
        let mut command = Command::new(&program);
        command.args(args).current_dir(directory);
        Self::supervise(program, command, false)
    }
    pub fn start_extension(
        program: PathBuf,
        args: Vec<String>,
        directory: &Path,
    ) -> Result<Self, String> {
        let command = ale_host_tools::sandbox::extension_server(&program, &args, directory)?;
        Ok(Self::supervise(program, command, true))
    }
    fn supervise(program: PathBuf, mut command: Command, isolated: bool) -> Self {
        let (outgoing, rx) = mpsc::sync_channel(16);
        let (tx, incoming) = mpsc::sync_channel(32);
        let (keep, stop) = mpsc::channel::<()>();
        let supervisor = thread::spawn(move || {
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            #[cfg(windows)]
            let started = ale_host_tools::spawn_peer(&mut command);
            #[cfg(not(windows))]
            let started = command.spawn().map(|child| (child, ()));
            let (mut child, _job) = match started {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = tx.send(Err(format!("Could not start {}: {e}", program.display())));
                    return;
                }
            };
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap());
            let errors = tx.clone();
            thread::spawn(move || {
                while let Ok(value) = rx.recv() {
                    if let Err(e) = write_message(&mut input, value) {
                        let _ = errors.send(Err(e.to_string()));
                        break;
                    }
                }
            });
            thread::spawn(move || {
                loop {
                    let message = read_message(&mut output).map_err(|e| {
                        if isolated {
                            format!("Isolated server disconnected. Check the sandbox and server runtime. {e}")
                        } else {
                            e
                        }
                    });
                    let failed = message.is_err();
                    if tx.send(message).is_err() || failed {
                        break;
                    }
                }
            });
            loop {
                if let Err(mpsc::RecvTimeoutError::Disconnected) =
                    stop.recv_timeout(Duration::from_millis(50))
                {
                    // Allow queued shutdown/disconnect messages to take effect.
                    for _ in 0..12 {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-(child.id() as i32), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
            }
        });
        Self {
            outgoing,
            incoming,
            _lifetime: keep,
            cleanup: Supervisor {
                join: Some(supervisor),
                wait: cfg!(test),
            },
        }
    }
    pub fn wait_on_drop(&mut self) {
        self.cleanup.wait = true;
    }
    pub fn send(&self, message: Value) -> Result<(), String> {
        self.outgoing
            .try_send(message)
            .map_err(|_| "Tool stopped or request queue full. Restart it.".into())
    }
    pub fn next(&self) -> Result<Option<Value>, String> {
        match self.incoming.try_recv() {
            Ok(value) => value.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("Tool disconnected.".into()),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnected_peer_does_not_leave_a_blocked_writer() {
        let dir = tempfile::tempdir().unwrap();
        let peer = Peer::start(
            std::env::current_exe().unwrap(),
            vec!["--list".into(), "--exact".into(), "no-such-test".into()],
            dir.path(),
        );
        let _ = peer.send(serde_json::json!({"id":1,"method":"initialize"}));
        let result = peer.incoming.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(result.is_err());
        drop(peer);
    }

    #[test]
    fn nonexistent_tool_reports_failure_and_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let peer = Peer::start(dir.path().join("no-tool"), vec![], dir.path());
        let error = peer
            .incoming
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert!(error.contains("Could not start"));
    }
    #[test]
    fn framed_unicode_and_rejected_input() {
        let mut data = Vec::new();
        let value = serde_json::json!({"text":"λ🦀"});
        write_message(&mut data, value.clone()).unwrap();
        assert_eq!(read_message(&mut data.as_slice()).unwrap(), value);
        for input in [
            "Content-Length: 9999999999\r\n\r\n",
            "Content-Length: 5\r\n\r\n{}",
            "Content-Length: bad\nContent-Length: 2\n\n{}",
            "Content-Length: +2\n\n{}",
            "Content-Length: 2\nContent-Length: 2\n\n{}",
        ] {
            assert!(read_message(&mut input.as_bytes()).is_err());
        }
    }
}
