//! Per-window, explicitly selected extension folder. No project discovery.
use super::*;
use ale_languages::{
    SyntaxLanguage,
    extensions::{Language, Registry},
};
use std::path::Path;

#[derive(Default)]
pub(crate) struct Extensions {
    pub registry: Registry,
    folder: Option<PathBuf>,
    loading: bool,
    transforming: bool,
    error: String,
    pub generation: u64,
}

impl Extensions {
    pub(super) fn profile(&self, path: &Path) -> Option<&Language> {
        self.registry.language(path.extension()?.to_str()?)
    }
    pub(crate) fn grammar(&self, name: &str) -> Option<SyntaxLanguage> {
        let path = Path::new(name);
        SyntaxLanguage::from_extension(path.extension()?.to_str()?)
            .or_else(|| SyntaxLanguage::from_id(&self.profile(path)?.grammar))
    }
}

impl AppShell {
    pub(crate) fn snippet_scope(&self) -> &str {
        let Some(path) = &self.path else { return "" };
        if let Some(lang) = self.extensions.profile(path) {
            return &lang.id;
        }
        path.extension()
            .and_then(|e| e.to_str())
            .and_then(SyntaxLanguage::from_extension)
            .map(SyntaxLanguage::id)
            .unwrap_or("")
    }

    pub(crate) fn run_transform(
        &mut self,
        generation: u64,
        package: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.systems_active || self.busy || self.extensions.generation != generation {
            return;
        }
        let Some((_, _, transform)) = self
            .extensions
            .registry
            .transforms(self.snippet_scope())
            .find(|(i, j, _)| *i == package && *j == index)
        else {
            return;
        };
        let editor = self.editor.clone();
        let view = editor.read(cx);
        let selection = view.selection();
        let range = selection.range();
        let path = self.path.clone();
        let epoch = view.document_epoch();
        let revision = view.content_revision();
        if self.extensions.transforming {
            self.status = "Wait for the current transform to finish.".into();
        } else if view.cursor_count() != 1
            || range.is_empty()
            || range.len() > ale_languages::transform::MAX_TEXT
        {
            self.status = "Select one block of text up to 64 KiB to transform.".into();
        } else {
            let input = view.selected_text();
            let bytes = transform.bytes.clone();
            self.status = format!("Running {}…", transform.title);
            self.extensions.transforming = true;
            let job = cx
                .background_executor()
                .spawn(async move { ale_languages::transform::run(&bytes, &input) });
            cx.spawn(async move |this, cx| {
                let result = job.await;
                let _ = this.update(cx, |s, cx| {
                    s.extensions.transforming = false;
                    let view = editor.read(cx);
                    s.status = if s.busy
                        || s.systems_active
                        || s.extensions.generation != generation
                        || s.editor.entity_id() != editor.entity_id()
                        || s.path != path
                        || view.document_epoch() != epoch
                        || view.content_revision() != revision
                        || view.selection() != selection
                        || view.cursor_count() != 1
                    {
                        "Transform discarded because the document, selection or package changed."
                            .into()
                    } else {
                        match result {
                            Err(e) => e,
                            Ok(text) if text == view.selected_text() => {
                                "Selection unchanged.".into()
                            }
                            Ok(text) => {
                                let start = range.start;
                                let end = start + text.chars().count();
                                editor.update(cx, |e, cx| {
                                    e.replace_range(range, &text, cx);
                                    e.select_range(start..end, cx);
                                });
                                "Selection transformed. Undo to revert.".into()
                            }
                        }
                    };
                    cx.notify();
                });
            })
            .detach();
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    pub(crate) fn insert_snippet(
        &mut self,
        generation: u64,
        package: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.systems_active || self.busy || self.extensions.generation != generation {
            return;
        }
        let Some((_, _, snippet)) = self
            .extensions
            .registry
            .snippets(self.snippet_scope())
            .find(|(i, j, _)| *i == package && *j == index)
        else {
            return;
        };
        if self.editor.read(cx).len_bytes() > 1024 * 1024 {
            self.status = "Snippets are available for documents up to 1 MiB.".into();
        } else if !self
            .editor
            .update(cx, |editor, cx| editor.insert_snippet(snippet, cx))
        {
            self.status = "Snippet expansion exceeds 16 MiB. Use fewer cursors.".into();
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn choose_extensions(&mut self, cx: &mut Context<Self>) {
        if self.extensions.loading {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose extensions folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picker.await;
            let _ = this.update(cx, |s, cx| match result {
                Ok(Ok(Some(paths))) if paths.len() == 1 => s.load_extensions(paths[0].clone(), cx),
                Ok(Ok(None)) => {}
                error => {
                    s.extensions.error = format!("Cannot open extensions folder · {error:?}");
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn load_extensions(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.extensions.loading {
            return;
        }
        self.extensions.loading = true;
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let result = Registry::load(&path);
            (path, result)
        });
        cx.spawn(async move |this, cx| {
            let (path, result) = job.await;
            let _ = this.update(cx, |s, cx| {
                s.extensions.loading = false;
                match result {
                    Ok(registry) => {
                        s.stop_extension_server();
                        s.extensions.folder = Some(path);
                        s.extensions.registry = registry;
                        s.extensions.error.clear();
                        s.extensions.generation = s.extensions.generation.wrapping_add(1);
                    }
                    Err(e) => s.extensions.error = e,
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn toggle_extension(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.extensions.loading {
            return;
        }
        self.extensions.registry.toggle(index);
        self.extensions.generation = self.extensions.generation.wrapping_add(1);
        self.stop_extension_server();
        cx.notify();
    }

    pub(crate) fn extensions_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.extensions;
        let mut toolbar = bar().child(
            button("choose-extensions", "Choose folder…")
                .on_click(cx.listener(|s, _, _, cx| s.choose_extensions(cx))),
        );
        if let Some(path) = state.folder.clone() {
            toolbar = toolbar.child(
                button("reload-extensions", "Reload")
                    .on_click(cx.listener(move |s, _, _, cx| s.load_extensions(path.clone(), cx))),
            );
        }
        let folder = if state.loading {
            "Reading manifests…".to_owned()
        } else {
            state
                .folder
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Choose a folder containing extension JSON files.".into())
        };
        let mut list=div().id("extension-list").flex_1().min_h_0().overflow_y_scroll()
            .child(div().whitespace_normal().child(folder))
            .child(div().text_color(rgb(0xa8b4c9)).whitespace_normal()
                .child("Enable packages for this window. Reload disables them. Start each language server separately in Language."));
        for error in std::iter::once(&state.error)
            .chain(&state.registry.errors)
            .filter(|s| !s.is_empty())
        {
            list = list.child(
                div()
                    .text_color(rgb(0xf7768e))
                    .whitespace_normal()
                    .child(error.clone()),
            );
        }
        for (index, package) in state.registry.packages.iter().enumerate() {
            let enabled = state.registry.enabled(index);
            let mut row = div().py_1().border_b_1().border_color(rgb(0x2a3342)).child(
                bar()
                    .child(
                        button(
                            ("extension", index),
                            if enabled { "Disable" } else { "Enable" },
                        )
                        .on_click(cx.listener(move |s, _, _, cx| s.toggle_extension(index, cx))),
                    )
                    .child(format!("{}  ·  {}", package.name, package.id)),
            );
            for l in &package.languages {
                let server = l
                    .server
                    .as_ref()
                    .map(|p| {
                        format!(
                            " · {} {}",
                            p.executable.display(),
                            shell_words::join(&p.args)
                        )
                    })
                    .unwrap_or_default();
                row = row.child(div().whitespace_normal().child(format!(
                    "{}  ·  .{}  ·  {} grammar{server}",
                    l.id,
                    l.extensions.join(", ."),
                    l.grammar
                )));
            }
            for snip in &package.snippets {
                row = row.child(
                    div()
                        .text_color(rgb(0x92baf7))
                        .whitespace_normal()
                        .child(format!("Snippet  ·  {}  ·  {}", snip.scope, snip.title)),
                );
            }
            for transform in &package.transforms {
                row = row.child(div().text_color(rgb(0x92baf7)).whitespace_normal().child(
                    format!(
                        "WebAssembly  ·  {}  ·  {}",
                        transform.scope, transform.title
                    ),
                ));
            }
            list = list.child(row);
        }
        pane().child(toolbar).child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn transform_selection_is_undoable_and_cannot_overwrite_an_edit(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/wasm");
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.extensions.registry = Registry::load(&dir).unwrap();
                s.toggle_extension(0, cx);
            })
        });
        cx.simulate_input("abcλ untouched");
        cx.update(|_, cx| {
            shell
                .read(cx)
                .editor
                .clone()
                .update(cx, |e, cx| e.select_range(0..4, cx))
        });
        cx.dispatch_action(CommandPalette);
        cx.simulate_input("transform uppercase");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = shell.read(cx).editor.read(cx);
            assert_eq!(view.text(), "ABCλ untouched");
            assert_eq!(view.selection().range(), 0..4);
        });
        cx.simulate_keystrokes("secondary-z");
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.editor.read(cx).text(), "abcλ untouched");
                s.run_transform(s.extensions.generation, 0, 0, w, cx);
                assert!(s.extensions.transforming);
                s.editor
                    .update(cx, |e, cx| e.replace_range(0..4, "new", cx));
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(shell.read(cx).editor.read(cx).text(), "new untouched");
            assert!(shell.read(cx).status.contains("discarded"));
        });
    }

    #[gpui::test]
    fn loading_enabling_inserting_undoing_and_disabling(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions");
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.path = Some("a.lesson".into());
                s.load_extensions(root.clone(), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.extensions.registry.packages.len(), 1);
                assert!(s.editor.read(cx).syntax_language().is_none());
                s.toggle_extension(0, cx);
            })
        });
        cx.simulate_input("  ");
        cx.dispatch_action(CommandPalette);
        cx.simulate_input("define a lesson");
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| {
            let e = shell.read(cx).editor.read(cx);
            assert_eq!(e.syntax_language(), Some(SyntaxLanguage::Python));
            assert_eq!(e.text(), "  def ():\n      pass");
            assert_eq!(e.selection().head, 6);
        });
        cx.simulate_keystrokes("secondary-z");
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                assert_eq!(s.editor.read(cx).text(), "  ");
                s.toggle_extension(0, cx);
                assert_eq!(s.snippet_scope(), "");
                s.load_extensions(root, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(!shell.extensions.registry.enabled(0));
            assert!(shell.editor.read(cx).syntax_language().is_none());
        });
    }
    #[gpui::test]
    fn enabling_a_server_is_inert_and_cancel_does_not_start_it(cx: &mut gpui::TestAppContext) {
        let dir = crate::persistence::fixture();
        let profile = serde_json::json!({
            "schema":1,"id":"custom","name":"Explicit only",
            "languages":[{"id":"special","extensions":["special"],"grammar":"go",
                "server":{"executable":std::env::current_exe().unwrap(),"args":["--version"]}}]
        });
        std::fs::write(dir.path().join("custom.json"), profile.to_string()).unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|_, cx| {
            shell.update(cx, |s, cx| {
                s.path = Some(dir.path().join("main.special"));
                s.load_extensions(dir.path().to_owned(), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| shell.update(cx, |s, cx| s.toggle_extension(0, cx)));
        cx.update(|w, cx| {
            shell.update(cx, |s, cx| {
                assert!(s.ide.language.client.is_none());
                s.start_language(w, cx);
            })
        });
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(shell.read(cx).ide.language.client.is_none()));
    }
}
