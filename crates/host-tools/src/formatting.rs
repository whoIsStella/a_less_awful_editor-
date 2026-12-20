//! Format snapshots with a trusted executable, never a project command.
//! Runs on a background worker, without the document path or project environment.
use ale_languages::SyntaxLanguage;
use std::{
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

pub const MAX_INPUT: usize = 512 * 1024;
const MAX_OUTPUT: usize = 2 * 1024 * 1024;

fn tool(language: SyntaxLanguage) -> (&'static str, &'static str) {
    match language {
        SyntaxLanguage::Rust => ("ALE_RUSTFMT", "rustfmt"),
        SyntaxLanguage::C | SyntaxLanguage::Cpp => ("ALE_CLANG_FORMAT", "clang-format"),
        SyntaxLanguage::Python => ("ALE_RUFF", "ruff"),
        SyntaxLanguage::Go => ("ALE_GOFMT", "gofmt"),
        _ => ("ALE_BIOME", "biome"),
    }
}

/// Search only conventional system installation directories. An explicit
/// override takes precedence even if invalid, so misconfiguration is visible.
pub fn program(language: SyntaxLanguage) -> PathBuf {
    let (key, name) = tool(language);
    if let Some(path) = std::env::var_os(key) {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    {
        let install = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        let package = match name {
            "gofmt" => "Go",
            "clang-format" => "LLVM",
            "rustfmt" => "Rust",
            "ruff" => "Ruff",
            _ => "Biome",
        };
        install
            .join(package)
            .join("bin")
            .join(format!("{name}.exe"))
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/local/go/bin",
            "/usr/bin",
        ] {
            let path = Path::new(dir).join(name);
            if path.is_file() {
                return path;
            }
        }
        Path::new("/usr/bin").join(name)
    }
}

pub fn format_text(language: SyntaxLanguage, program: &Path, text: &str) -> Result<String, String> {
    if text.len() > MAX_INPUT {
        return Err("Formatting is limited to 512 KiB.".into());
    }
    let (key, name) = tool(language);
    if !program.is_absolute() || !program.is_file() {
        return Err(format!(
            "Set {key} to the absolute path of a trusted {name} executable."
        ));
    }
    #[cfg(windows)]
    if !program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(format!("{key} must point to a native .exe file."));
    }
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    if body.trim().is_empty() {
        return Ok(text.into());
    }
    let lf = body.replace("\r\n", "\n");
    if lf.contains('\r')
        || (body.contains("\r\n") && body.matches('\n').count() != body.matches("\r\n").count())
    {
        return Err("Formatting skipped to preserve mixed or CR-only line endings.".into());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut input =
        tempfile::tempfile_in(dir.path()).map_err(|e| format!("Cannot prepare input: {e}"))?;
    input
        .write_all(lf.as_bytes())
        .and_then(|_| input.rewind())
        .map_err(|e| e.to_string())?;
    let mut command = Command::new(program);
    command.current_dir(dir.path()).env_clear().stdin(input);
    #[cfg(not(windows))]
    command
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("TMPDIR", dir.path());
    #[cfg(windows)]
    {
        // Native tools can require Windows system DLLs and a writable temp folder.
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Missing Windows system folder.")?;
        command
            .env("SystemRoot", &root)
            .env("PATH", root.join("System32"))
            .env("TEMP", dir.path())
            .env("TMP", dir.path());
    }
    match language {
        SyntaxLanguage::Rust => {
            let config = dir.path().join("rustfmt.toml");
            fs::write(&config, "").map_err(|e| e.to_string())?;
            command
                .args(["--edition", "2024", "--emit", "stdout", "--config-path"])
                .arg(config);
        }
        SyntaxLanguage::Go => {
            command.env("GOMAXPROCS", "2");
        }
        SyntaxLanguage::Python => {
            command.args([
                "format",
                "--isolated",
                "--no-cache",
                "--stdin-filename",
                "input.py",
                "-",
            ]);
        }
        SyntaxLanguage::C | SyntaxLanguage::Cpp => {
            command.args([
                "--style=LLVM",
                "--fail-on-incomplete-format",
                if language == SyntaxLanguage::C {
                    "--assume-filename=input.c"
                } else {
                    "--assume-filename=input.cpp"
                },
            ]);
        }
        lang => {
            let extension = match lang {
                SyntaxLanguage::JavaScript => "js",
                SyntaxLanguage::Jsx => "jsx",
                SyntaxLanguage::TypeScript => "ts",
                SyntaxLanguage::Tsx => "tsx",
                SyntaxLanguage::Json => "json",
                _ => unreachable!(),
            };
            command
                .env("RAYON_NUM_THREADS", "2")
                .args(["format", &format!("--stdin-file-path=input.{extension}")]);
        }
    }
    crate::restrict(&mut command);
    let output = capture(command, dir.path())?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(4096)]);
        return Err(format!(
            "Formatter failed ({}) {}",
            output.status,
            detail.lines().next().unwrap_or("")
        ));
    }
    restore_text(&output.stdout, body, body.len() != text.len())
}

fn restore_text(output: &[u8], body: &str, bom: bool) -> Result<String, String> {
    let raw = std::str::from_utf8(output).map_err(|_| "Formatter produced non-UTF-8 output.")?;
    // Native Windows tools can return CRLF regardless of the input style.
    let mut result = raw
        .strip_prefix('\u{feff}')
        .unwrap_or(raw)
        .replace("\r\n", "\n");
    if output.len() >= MAX_OUTPUT
        || result.trim().is_empty()
        || result
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err("Formatter returned empty, invalid or oversized output.".into());
    }
    if !body.ends_with('\n') {
        result.truncate(result.trim_end_matches('\n').len());
    } else if !result.ends_with('\n') {
        result.push('\n');
    }
    if body.contains("\r\n") {
        result = result.replace('\n', "\r\n");
    }
    if bom {
        result.insert(0, '\u{feff}');
    }
    if result.len() >= MAX_OUTPUT {
        return Err("Formatted document exceeds 2 MiB.".into());
    }
    Ok(result)
}

#[cfg(not(windows))]
fn capture(mut command: Command, dir: &Path) -> Result<std::process::Output, String> {
    // RLIMIT_FSIZE bounds each file before we start reading.
    let file = || tempfile::tempfile_in(dir).map_err(|e| format!("Cannot prepare output: {e}"));
    let stdout = file()?;
    let stderr = file()?;
    command
        .stdout(stdout.try_clone().map_err(|e| e.to_string())?)
        .stderr(stderr.try_clone().map_err(|e| e.to_string())?);
    let status = crate::wait(&mut command, &AtomicBool::new(false))?;
    let read = |mut f: fs::File, limit| {
        let mut bytes = Vec::new();
        f.rewind()
            .and_then(|_| f.take(limit).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(bytes)
    };
    Ok(std::process::Output {
        status,
        stdout: read(stdout, MAX_OUTPUT as u64)?,
        stderr: read(stderr, 4096)?,
    })
}

#[cfg(windows)]
fn capture(mut command: Command, _: &Path) -> Result<std::process::Output, String> {
    // Windows has no per-file size rlimit. Read both streams concurrently
    // through bounded pipes. Job closure releases inherited child endpoints.
    let stream = || {
        let (reader, writer) = std::io::pipe().map_err(|e| e.to_string())?;
        let task = std::thread::Builder::new()
            .spawn(move || {
                let mut bytes = Vec::new();
                reader
                    .take(MAX_OUTPUT as u64)
                    .read_to_end(&mut bytes)
                    .map(|_| bytes)
            })
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((task, writer))
    };
    let (out, stdout) = stream()?;
    let (err, stderr) = stream()?;
    command.stdout(stdout).stderr(stderr);
    let status = crate::wait(&mut command, &AtomicBool::new(false))?;
    drop(command);
    let join = |t: std::thread::JoinHandle<std::io::Result<Vec<u8>>>| {
        t.join()
            .map_err(|_| "Formatter reader stopped.")?
            .map_err(|e| e.to_string())
    };
    Ok(std::process::Output {
        status,
        stdout: join(out)?,
        stderr: join(err)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_input_is_rejected_before_launch() {
        let path = std::env::current_exe().unwrap();
        let lang = SyntaxLanguage::C;
        assert!(format_text(lang, Path::new("relative"), "int x;").is_err());
        for text in ["x\r\ny\n", "x\ry"] {
            assert!(
                format_text(lang, &path, text)
                    .unwrap_err()
                    .contains("mixed")
            );
        }
        assert!(format_text(lang, &path, &"x".repeat(MAX_INPUT + 1)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn formatter_failures_and_empty_output_are_rejected() {
        for executable in ["/usr/bin/false", "/usr/bin/true"] {
            assert!(format_text(SyntaxLanguage::C, Path::new(executable), "int x;").is_err());
        }
    }

    #[test]
    fn validates_and_converts_formatter_output_for_both_platform_styles() {
        for invalid in [b"".as_slice(), b"\xff", b"a\rb", b"abc\0", b" \r\n"] {
            assert!(restore_text(invalid, "x", false).is_err());
        }
        assert!(restore_text(&vec![b'x'; MAX_OUTPUT], "x", false).is_err());
        assert_eq!(restore_text(b"x\r\ny\r\n", "x\ny", false).unwrap(), "x\ny");
        assert_eq!(
            restore_text(b"x\ny", "x\r\ny\r\n", true).unwrap(),
            "\u{feff}x\r\ny\r\n"
        );
        assert_eq!(restore_text(b"x\r\n", "x\n", false).unwrap(), "x\n");
        assert_eq!(restore_text(b"x\n\n", "x", false).unwrap(), "x");
    }

    #[test]
    fn configured_formatters_preserve_bom_and_newlines() {
        for (lang, input, expected) in [
            (SyntaxLanguage::Rust, "fn main(){let x=1;}", "let x = 1;"),
            (SyntaxLanguage::C, "int main(){return 0;}", "int main() {"),
            (SyntaxLanguage::Cpp, "class X{int x;};", "class X {"),
            (SyntaxLanguage::Python, "answer=42", "answer = 42"),
            (
                SyntaxLanguage::Go,
                "package main\r\nfunc f()int{return 42}",
                "func f() int",
            ),
            (
                SyntaxLanguage::TypeScript,
                "const x:number=42",
                "x: number = 42",
            ),
            (SyntaxLanguage::JavaScript, "const x=42", "x = 42"),
            (SyntaxLanguage::Jsx, "const x=<a/>", "x = <a"),
            (SyntaxLanguage::Tsx, "const x=<a/>", "x = <a"),
            (SyntaxLanguage::Json, r#"{"x":42}"#, r#""x": 42"#),
        ] {
            let path = program(lang);
            if !path.is_file() {
                assert!(
                    std::env::var_os("ALE_REQUIRE_FORMATTERS").is_none()
                        && std::env::var_os(tool(lang).0).is_none(),
                    "Missing {lang:?} formatter at {}",
                    path.display()
                );
                continue;
            }
            let source = format!("\u{feff}{input}\r\n");
            let formatted =
                format_text(lang, &path, &source).unwrap_or_else(|e| panic!("{lang:?} {e}"));
            assert!(formatted.starts_with('\u{feff}'));
            assert!(formatted.ends_with("\r\n"));
            assert!(!formatted.replace("\r\n", "").contains('\n'));
            assert!(formatted.contains(expected), "{formatted}");
        }
    }
}
