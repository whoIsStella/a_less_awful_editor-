//! External extension servers are launched separately from trusted, built-in tools.
//! Never silently downgrade an unavailable sandbox to a normal host process.
use std::{path::Path, process::Command};

pub fn extension_server(
    program: &Path,
    args: &[String],
    directory: &Path,
) -> Result<Command, String> {
    if !program.is_absolute()
        || !program.is_file()
        || !directory.is_absolute()
        || !directory.is_dir()
    {
        return Err("Choose an existing server executable and project directory.".into());
    }
    let project = directory.canonicalize().map_err(|e| e.to_string())?;
    let executable = program.canonicalize().map_err(|e| e.to_string())?;
    let home = std::env::home_dir().map(|path| path.canonicalize().unwrap_or(path));
    if project.parent().is_none() || home.is_some_and(|h| h.starts_with(&project)) {
        return Err("Choose a project folder below the filesystem root or home directory.".into());
    }
    let mut command = platform(&executable, &project)?;
    command
        .current_dir(&project)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("HOME", "/nonexistent");
    Ok(command)
}

#[cfg(target_os = "linux")]
fn platform(program: &Path, project: &Path) -> Result<Command, String> {
    const BWRAP: &str = "/usr/bin/bwrap";
    if !Path::new(BWRAP).is_file() {
        return Err("Install bubblewrap to start isolated extension servers.".into());
    }
    if ["/proc", "/dev", "/sys"]
        .iter()
        .any(|root| project.starts_with(root) || program.starts_with(root))
    {
        return Err("System pseudo-filesystems cannot host an extension or workspace.".into());
    }
    let mut command = Command::new(BWRAP);
    command.args([
        "--unshare-user",
        "--unshare-all",
        "--disable-userns",
        "--new-session",
        "--die-with-parent",
        "--cap-drop",
        "ALL",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--size",
        "134217728",
        "--tmpfs",
        "/tmp",
    ]);
    // Mount the project at its host path so LSP file URIs need no translation.
    // Only mount the individual executable outside standard runtime directories.
    let runtime = ["/usr", "/bin", "/lib", "/lib64"];
    for dir in runtime {
        if Path::new(dir).is_dir() {
            command.args(["--ro-bind", dir, dir]);
        }
    }
    let in_runtime = |path: &Path| runtime.iter().any(|r| path.starts_with(r));
    if !in_runtime(project) {
        command.arg("--ro-bind").arg(project).arg(project);
    }
    if !in_runtime(program) && !program.starts_with(project) {
        command.arg("--ro-bind").arg(program).arg(program);
    }
    command.arg("--chdir").arg(project).arg("--").arg(program);
    Ok(command)
}

#[cfg(target_os = "macos")]
fn platform(program: &Path, project: &Path) -> Result<Command, String> {
    const SANDBOX: &str = "/usr/bin/sandbox-exec";
    if !Path::new(SANDBOX).is_file() {
        return Err("This Mac has no sandbox-exec. Extension servers are disabled.".into());
    }
    // Paths are parameters, never interpolated into the policy.
    let mut command = Command::new(SANDBOX);
    for (key, path) in [("PROJECT=", project), ("TOOL=", program)] {
        let mut param = std::ffi::OsString::from(key);
        param.push(path);
        command.arg("-D").arg(param);
    }
    command
        .args([
            "-p",
            r#"
        (version 1)
        (deny default)
        (import "system.sb")
        (deny network*)
        (allow process-exec process-fork sysctl-read)
        (allow signal (target self))
        (allow file-read* file-map-executable
            (literal (param "TOOL"))
            (subpath (param "PROJECT"))
            (subpath "/System/Library") (subpath "/usr/lib") (subpath "/usr/bin")
            (subpath "/bin") (subpath "/dev/fd")
            (literal "/dev/null") (literal "/dev/urandom"))
        (allow file-write-data (literal "/dev/null"))
    "#,
        ])
        .arg(program);
    Ok(command)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn platform(_: &Path, _: &Path) -> Result<Command, String> {
    Err("Isolated extension servers are unavailable on this system. Built-in servers, snippets and file associations are still available.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_relative_and_global_roots() {
        let exe = std::env::current_exe().unwrap();
        assert!(extension_server(&exe, &[], Path::new(".")).is_err());
        assert!(extension_server(&exe, &[], exe.ancestors().last().unwrap()).is_err());
        if let Some(home) = std::env::home_dir() {
            for broad in home.ancestors() {
                assert!(extension_server(&exe, &[], broad).is_err());
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "requires the platform sandbox"]
    fn isolated_child_can_only_read_project_and_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("a project (test)");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("input"), "hello").unwrap();
        std::fs::write(temp.path().join("private"), "private").unwrap();
        std::os::unix::fs::symlink("../private", root.join("link")).unwrap();
        let script = r#"
            test -z "$USER$SSH_AUTH_SOCK$GITHUB_TOKEN" || exit 11
            test "$(/bin/cat input)" = hello || exit 12
            if /bin/cat ../private || /bin/cat link; then exit 13; fi
            if (echo changed > input) || (echo changed > newfile); then exit 14; fi
            printf 'isolated'
        "#;
        let output = extension_server(Path::new("/bin/sh"), &["-c".into(), script.into()], &root)
            .unwrap()
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"isolated");
        assert_eq!(std::fs::read(root.join("input")).unwrap(), b"hello");
        assert!(!root.join("newfile").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires bubblewrap and Python 3"]
    fn isolated_child_has_no_host_network_or_shared_tmp() {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let project = tempfile::tempdir().unwrap();
        let marker = tempfile::NamedTempFile::new_in("/tmp").unwrap();
        let script = r#"
import os, socket, sys
assert not os.path.exists(sys.argv[1])
with socket.socket() as sock:
    sock.settimeout(1)
    assert sock.connect_ex(('127.0.0.1',int(sys.argv[2]))) != 0
"#;
        let output = extension_server(
            Path::new("/usr/bin/python3"),
            &[
                "-I".into(),
                "-S".into(),
                "-c".into(),
                script.into(),
                marker.path().display().to_string(),
                listener.local_addr().unwrap().port().to_string(),
            ],
            project.path(),
        )
        .unwrap()
        .output()
        .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[cfg(windows)]
    #[test]
    fn unsupported_host_never_falls_back_to_direct_execution() {
        let dir = tempfile::tempdir().unwrap();
        assert!(extension_server(&std::env::current_exe().unwrap(), &[], dir.path()).is_err());
    }
}
