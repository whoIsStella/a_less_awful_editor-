//! Format a snapshot on explicit request. Never pass the document path to a tool.
use super::*;
use ale_editor_view::SyntaxLanguage;
use std::{fs, io::Read, path::Path, process::Command, sync::atomic::AtomicBool};

fn program(language: SyntaxLanguage) -> PathBuf {
    let (key, default) = match language {
        SyntaxLanguage::Rust => ("ALE_RUSTFMT", "/usr/bin/rustfmt"),
        SyntaxLanguage::C | SyntaxLanguage::Cpp => ("ALE_CLANG_FORMAT", "/usr/bin/clang-format"),
        SyntaxLanguage::Python => ("ALE_RUFF", "/usr/bin/ruff"),
        SyntaxLanguage::Go => ("ALE_GOFMT", "/usr/bin/gofmt"),
        _ => ("ALE_BIOME", "/usr/bin/biome"),
    };
    std::env::var_os(key)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.into())
}

fn format_text(language: SyntaxLanguage, program: &Path, text: &str) -> Result<String, String> {
    if !cfg!(target_os = "linux") || !program.is_absolute() {
        return Err("Formatting requires Linux and an absolute formatter path.".into());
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
    let file = |name: &str| {
        tempfile::tempfile_in(dir.path()).map_err(|e| format!("Cannot prepare {name}: {e}"))
    };
    let mut input = file("input")?;
    let mut output = file("output")?;
    let mut errors = file("diagnostics")?;
    use std::io::{Seek, Write};
    input
        .write_all(lf.as_bytes())
        .and_then(|_| input.rewind())
        .map_err(|e| e.to_string())?;
    let mut command = Command::new(program);
    command
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .stdin(input)
        .stdout(output.try_clone().map_err(|e| e.to_string())?)
        .stderr(errors.try_clone().map_err(|e| e.to_string())?);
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
    host_tool::restrict(&mut command);
    let status = host_tool::wait(&mut command, &AtomicBool::new(false))?;
    if !status.success() {
        let mut detail = String::new();
        errors
            .rewind()
            .and_then(|_| errors.take(4096).read_to_string(&mut detail))
            .ok();
        return Err(format!(
            "Formatter failed ({status}) {}",
            detail.lines().next().unwrap_or("")
        ));
    }
    let mut result = String::new();
    output
        .rewind()
        .and_then(|_| output.take(2 * 1024 * 1024).read_to_string(&mut result))
        .map_err(|e| e.to_string())?;
    if result.trim().is_empty()
        || result.len() >= 2 * 1024 * 1024
        || result
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err("Formatter returned empty, invalid or oversized output.".into());
    }
    if !body.ends_with('\n') && result.ends_with('\n') {
        result.pop();
    }
    if body.ends_with('\n') && !result.ends_with('\n') {
        result.push('\n');
    }
    if body.contains("\r\n") {
        result = result.replace('\n', "\r\n");
    }
    if body.len() != text.len() {
        result.insert(0, '\u{feff}');
    }
    Ok(result)
}

impl AppShell {
    pub(crate) fn format_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.commands.formatting
            || self.systems_active
            || !self.editor.read(cx).focus_handle(cx).is_focused(window)
        {
            return;
        }
        let Some(language) = self.editor.read(cx).syntax_language() else {
            self.status =
                "Choose a source file with a supported language before formatting.".into();
            cx.notify();
            return;
        };
        let editor = self.editor.clone();
        if editor.read(cx).len_bytes() > 512 * 1024 {
            self.status = "Formatting is limited to 512 KiB.".into();
            cx.notify();
            return;
        }
        let input = editor.read(cx).text();
        let revision = editor.read(cx).content_revision();
        let path = self.path.clone();
        self.commands.formatting = true;
        self.status = "Formatting…".into();
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let result = format_text(language, &program(language), &input);
            (input, result)
        });
        cx.spawn(async move |this, cx| {
            let (input, result) = job.await;
            let _ = this.update(cx, |shell, cx| {
                shell.commands.formatting = false;
                shell.status = if shell.busy
                    || shell.systems_active
                    || shell.path != path
                    || shell.editor.entity_id() != editor.entity_id()
                    || editor.read(cx).content_revision() != revision
                    || editor.read(cx).text() != input
                {
                    "Formatting discarded because the document changed.".into()
                } else {
                    match result {
                        Err(message) => message,
                        Ok(text) if text == input => "Already formatted.".into(),
                        Ok(text) => {
                            editor.update(cx, |e, cx| {
                                let cursor = e.cursor();
                                e.replace_document(&text, cx);
                                e.go_to_location(cursor.line, cursor.column, cx);
                            });
                            "Formatted document. Undo to revert.".into()
                        }
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    #[test]
    fn formatter_failure_and_unsafe_output_are_rejected() {
        for executable in ["/usr/bin/false", "/usr/bin/true", "relative"] {
            assert!(format_text(SyntaxLanguage::C, Path::new(executable), "int x;").is_err());
        }
        assert!(
            format_text(SyntaxLanguage::C, Path::new("/usr/bin/true"), "x\r\ny\n")
                .unwrap_err()
                .contains("mixed")
        );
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
                    std::env::var_os("ALE_REQUIRE_FORMATTERS").is_none(),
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

    #[gpui::test]
    fn format_document_is_undoable_and_stale_results_are_discarded(cx: &mut TestAppContext) {
        if !program(SyntaxLanguage::C).is_file() {
            return;
        }
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.path = Some("test.c".into());
                cx.notify();
            })
        });
        let input = "int main(){return 0;}";
        cx.simulate_input(input);
        cx.dispatch_action(FormatDocument);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                shell.read(cx).editor.read(cx).text(),
                "int main() { return 0; }",
                "{}",
                shell.read(cx).status
            )
        });
        cx.simulate_keystrokes("ctrl-z");
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.editor.read(cx).text(), input);
                s.format_document(window, cx);
                s.editor.update(cx, |e, cx| e.replace_document("newer", cx));
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.editor.read(cx).text(), "newer");
            assert!(s.status.contains("discarded"));
        });
    }
}
