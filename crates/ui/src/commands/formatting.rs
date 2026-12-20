//! Format only the snapshot explicitly selected by the user.
use super::*;
use ale_host_tools::formatting::{MAX_INPUT, format_text, program};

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
        if editor.read(cx).len_bytes() > MAX_INPUT {
            self.status = "Formatting is limited to 512 KiB.".into();
            cx.notify();
            return;
        }
        let input = editor.read(cx).text();
        let epoch = editor.read(cx).document_epoch();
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
                    || editor.read(cx).syntax_language() != Some(language)
                    || editor.read(cx).document_epoch() != epoch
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

#[cfg(test)]
mod tests {
    use super::*;
    use ale_editor_view::SyntaxLanguage;
    use gpui::TestAppContext;
    #[gpui::test]
    fn format_document_is_undoable_and_stale_results_are_discarded(cx: &mut TestAppContext) {
        let (file, input, expected) = if std::env::var_os("ALE_RUSTFMT").is_some() {
            ("test.rs", "fn f()->i32{42}", "fn f() -> i32 {\n    42\n}")
        } else if program(SyntaxLanguage::C).is_file() {
            (
                "test.c",
                "int main(){return 0;}",
                "int main() { return 0; }",
            )
        } else {
            return;
        };
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.path = Some(file.into());
                cx.notify();
            })
        });
        cx.simulate_input(input);
        cx.dispatch_action(FormatDocument);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                shell.read(cx).editor.read(cx).text(),
                expected,
                "{}",
                shell.read(cx).status
            )
        });
        cx.simulate_keystrokes("secondary-z");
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
        // Reopening the same bytes can reuse the previous content revision.
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let fresh = || ale_editor_core::EditorBuffer::with_text(input);
                s.editor.update(cx, |e, cx| e.load(fresh(), cx));
                s.format_document(window, cx);
                assert!(s.commands.formatting);
                s.editor.update(cx, |e, cx| e.load(fresh(), cx));
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = shell.read(cx);
            assert_eq!(s.editor.read(cx).text(), input);
            assert!(s.status.contains("discarded"));
        });
    }
}
