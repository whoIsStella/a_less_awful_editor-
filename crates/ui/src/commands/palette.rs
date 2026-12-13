//! Search the same commands and shortcuts shown by the in-window menus.
use super::*;

const PAGE: usize = 9;

pub(crate) struct Palette {
    pub(crate) input: Entity<EditorView>,
    pub(crate) visible: bool,
    selected: usize,
    query: String,
    text_editor: bool,
}

impl Palette {
    pub(super) fn new(cx: &mut Context<AppShell>) -> Self {
        let input = cx.new(|cx| EditorView::input("", cx));
        cx.observe(&input, |shell, input, cx| {
            let palette = &mut shell.commands.palette;
            if palette.visible {
                let query = input.read(cx).text();
                if query != palette.query {
                    palette.query = query;
                    palette.selected = 0;
                    cx.notify();
                }
            }
        })
        .detach();
        Self {
            input,
            visible: false,
            selected: 0,
            query: String::new(),
            text_editor: false,
        }
    }
}

struct Entry {
    category: &'static str,
    label: String,
    shortcut: &'static str,
    command: Command,
}

fn matches(query: &str, text_editor: bool) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    let mut results = Vec::new();
    for (index, category) in MENU_NAMES.iter().enumerate() {
        for (label, shortcut, command) in items(index) {
            if matches!(command, Command::Palette)
                || (!text_editor && matches!(command, Command::Format))
                || (!text_editor
                    && matches!(
                        command,
                        Command::Edit(
                            EditCommand::Cursor(_)
                                | EditCommand::Lines(_)
                                | EditCommand::Surround(..)
                        )
                    ))
            {
                continue;
            }
            let name = label.to_lowercase();
            let title = format!("{} {name}", category.to_lowercase());
            let rank = if name.starts_with(&query) {
                0
            } else if query.split_whitespace().all(|word| title.contains(word)) {
                1
            } else {
                let mut chars = name.chars();
                if !query.chars().all(|c| chars.any(|letter| letter == c)) {
                    continue;
                }
                2
            };
            results.push((
                rank,
                Entry {
                    category,
                    label: label.into(),
                    shortcut,
                    command,
                },
            ));
        }
    }
    results.sort_by_key(|r| r.0);
    results.into_iter().map(|(_, entry)| entry).collect()
}

impl AppShell {
    fn palette_entries(&self, query: &str, text_editor: bool) -> Vec<Entry> {
        let mut entries = matches(query, text_editor);
        if !text_editor {
            return entries;
        }
        let q = query.trim().to_lowercase();
        // Snippet titles are supplied by packages. Keep the user's built-in
        // prefix matches first, including exact command names like Save.
        let mut at = entries
            .iter()
            .take_while(|e| e.label.to_lowercase().starts_with(&q))
            .count();
        let generation = self.extensions.generation;
        let mut add_entry =
            |package: usize, category: &'static str, title: &str, command: Command| {
                let name = &self.extensions.registry.packages[package].name;
                let label = format!("{title}  ·  {name}");
                let full_name = format!("{category} {label}").to_lowercase();
                if !q.split_whitespace().all(|word| full_name.contains(word)) {
                    return;
                }
                let entry = Entry {
                    category,
                    label,
                    shortcut: "",
                    command,
                };
                if !q.is_empty() && title.to_lowercase().starts_with(&q) {
                    entries.insert(at, entry);
                    at += 1;
                } else {
                    entries.push(entry);
                }
            };
        for (package, item, snippet) in self.extensions.registry.snippets(self.snippet_scope()) {
            add_entry(
                package,
                "Snippet",
                &snippet.title,
                Command::Snippet(generation, package, item),
            );
        }
        for (package, item, transform) in self.extensions.registry.transforms(self.snippet_scope())
        {
            add_entry(
                package,
                "Transform",
                &transform.title,
                Command::Transform(generation, package, item),
            );
        }
        entries
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.commands.palette.visible {
            return;
        }
        if self.commands.menu.take().is_none() {
            self.commands.return_focus = window.focused(cx);
        }
        let palette = &mut self.commands.palette;
        palette.text_editor = !self.systems_active
            && self.commands.return_focus.as_ref() == Some(&self.editor.read(cx).focus_handle(cx));
        palette.visible = true;
        palette.selected = 0;
        palette.query.clear();
        palette.input.update(cx, |input, cx| {
            input.load(ale_editor_core::EditorBuffer::new(), cx)
        });
        palette.input.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn submit_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let p = &self.commands.palette;
        if p.visible
            && let Some(entry) = self
                .palette_entries(&p.input.read(cx).text(), p.text_editor)
                .get(p.selected)
        {
            self.execute_command(entry.command, window, cx);
        }
    }

    fn palette_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let p = &self.commands.palette;
        let count = self.palette_entries(&p.query, p.text_editor).len().max(1);
        let p = &mut self.commands.palette;
        match event.keystroke.key.as_str() {
            "escape" => self.close_menu(window, cx),
            "down" => p.selected = (p.selected + 1) % count,
            "up" => p.selected = (p.selected + count - 1) % count,
            "pagedown" => p.selected = (p.selected + PAGE).min(count - 1),
            "pageup" => p.selected = p.selected.saturating_sub(PAGE),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn palette_popup(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.commands.palette;
        let entries = self.palette_entries(&p.query, p.text_editor);
        let total = entries.len();
        let start = p
            .selected
            .saturating_sub(PAGE / 2)
            .min(total.saturating_sub(PAGE));
        div()
            .absolute()
            .top(px(34.))
            .left(gpui::relative(0.15))
            .w(gpui::relative(0.7))
            .flex()
            .flex_col()
            .p_2()
            .gap_1()
            .bg(rgb(0x1b2028))
            .border_1()
            .border_color(rgb(0x465064))
            .shadow_lg()
            .occlude()
            .capture_key_down(cx.listener(Self::palette_key))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_menu(window, cx)))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_color(rgb(0xabb9cf))
                    .child("Command Palette")
                    .child(format!(
                        "{} / {total}",
                        if total == 0 { 0 } else { p.selected + 1 }
                    )),
            )
            .child(div().h(px(28.)).bg(rgb(0x10141a)).child(p.input.clone()))
            .when(total == 0, |v| v.child("No matching commands"))
            .children(
                entries
                    .into_iter()
                    .enumerate()
                    .skip(start)
                    .take(PAGE)
                    .map(|(row, entry)| {
                        let key = if cfg!(target_os = "macos") {
                            entry.shortcut.replace("Ctrl", "Cmd")
                        } else {
                            entry.shortcut.into()
                        };
                        div()
                            .id(("palette-entry", row))
                            .h(px(27.))
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .when(row == p.selected, |v| v.bg(rgb(0x30436a)))
                            .hover(|v| v.bg(rgb(0x28364b)))
                            .child(
                                div()
                                    .w(px(78.))
                                    .text_color(rgb(0xabb9cf))
                                    .child(entry.category),
                            )
                            .child(div().flex_1().truncate().child(entry.label))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(0xabb9cf))
                                    .child(key),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.execute_command(entry.command, window, cx)
                            }))
                    }),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0xabb9cf))
                    .child("↑ ↓ choose   ·   Enter run   ·   Esc cancel"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    #[test]
    fn ranks_names_before_fuzzy_matches_and_filters_by_context() {
        assert_eq!(matches("save", true)[0].label, "Save");
        assert_eq!(
            matches("code below", true)[0].label,
            "Duplicate Lines Below"
        );
        assert_eq!(matches("dplblw", true)[0].label, "Duplicate Lines Below");
        assert!(matches("duplicate", false).is_empty());
    }

    #[gpui::test]
    fn builtin_prefixes_take_priority_and_snippets_edit_all_matches(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("test.json"),
            r#"{
            "schema":1,"id":"test","name":"Test",
            "snippets":[{"title":"Save","scope":"*","body":"save($0)"}]
        }"#,
        )
        .unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|_, cx| {
            shell.update(cx, |s, _| {
                s.extensions.registry =
                    ale_languages::extensions::Registry::load(dir.path()).unwrap();
                s.extensions.registry.toggle(0);
                let matches = s.palette_entries("save", true);
                assert_eq!(matches[0].label, "Save");
                assert!(matches.iter().any(|e| e.category == "Snippet"));
            })
        });
        cx.simulate_input("cat cat");
        cx.simulate_keystrokes("secondary-home secondary-d secondary-d");
        cx.dispatch_action(CommandPalette);
        cx.simulate_input("snippet save");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("犬");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "save(犬) save(犬)"));
        cx.simulate_keystrokes("secondary-z secondary-z");
        cx.update(|_, cx| {
            let view = shell.read(cx).editor.read(cx);
            assert_eq!(view.text(), "cat cat");
            assert_eq!(view.cursor_count(), 2);
        });
    }

    #[gpui::test]
    fn palette_runs_selected_command_and_restores_editor(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("one\ntwo");
        cx.dispatch_action(CommandPalette);
        cx.simulate_input("duplicate");
        cx.simulate_keystrokes("down enter");
        cx.simulate_input("!");
        cx.update(|_, cx| {
            let s = shell.read(cx);
            assert!(!s.commands.palette.visible);
            assert_eq!(s.editor.read(cx).text(), "one\ntwo\ntwo!");
        });
        cx.simulate_keystrokes("secondary-z secondary-z alt-up");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "two\none"));
    }

    #[gpui::test]
    fn empty_results_and_escape_leave_find_intact(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.dispatch_action(Find);
        cx.simulate_input("ab");
        cx.dispatch_action(CommandPalette);
        cx.simulate_input("zzz");
        cx.simulate_keystrokes("down enter");
        cx.update(|_, cx| assert!(shell.read(cx).commands.palette.visible));
        cx.simulate_keystrokes("escape");
        cx.simulate_input("c");
        cx.update(|_, cx| assert_eq!(shell.read(cx).commands.input.read(cx).text(), "abc"));
    }

    #[gpui::test]
    fn block_keys_indent_and_undo_as_one_edit(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("a\nb");
        cx.simulate_keystrokes("secondary-a tab");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "\ta\n\tb"));
        cx.simulate_keystrokes("shift-tab secondary-end enter");
        cx.simulate_input("  c");
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "a\nb\n  c\n  "));
        cx.simulate_keystrokes("secondary-z secondary-shift-k");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "a\nb"));
    }
}
