//! Compact in-window menus and transient navigation inputs, including on Linux.
use super::*;
use ale_editor_core::LineCommand;
use ale_editor_view::EditCommand;
mod formatting;
mod palette;
use gpui::{FocusHandle, KeyDownEvent};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Bar {
    BreakpointRule,
    DebugArguments,
    Rename,
    Find,
    Line,
}
pub(super) struct CommandState {
    pub input: Entity<EditorView>,
    pub bar: Option<Bar>,
    pub menu: Option<usize>,
    pub palette: palette::Palette,
    selected: usize,
    focus: FocusHandle,
    pub(super) return_focus: Option<FocusHandle>,
    generation: u64,
    searching: bool,
    formatting: bool,
    find_query: String,
}
impl CommandState {
    pub fn new(cx: &mut Context<AppShell>) -> Self {
        Self {
            input: cx.new(|cx| EditorView::input("", cx)),
            bar: None,
            menu: None,
            palette: palette::Palette::new(cx),
            selected: 0,
            focus: cx.focus_handle(),
            return_focus: None,
            generation: 0,
            searching: false,
            formatting: false,
            find_query: String::new(),
        }
    }
}
#[derive(Clone, Copy)]
enum Command {
    Extensions,
    Snippet(u64, usize, usize),
    Transform(u64, usize, usize),
    New,
    Open,
    Folder,
    Inspect,
    Save,
    SaveAs,
    Close,
    Quit,
    Edit(EditCommand),
    Find,
    QuickOpen,
    Palette,
    Format,
    FindWorkspace,
    NextMatch,
    PreviousMatch,
    Line,
    Files,
    Git,
    StartLanguage,
    ProjectBuild,
    ProjectTests,
    ProjectStop,
    Diagnostic,
    RenameSymbol,
    DebugTool(ide::DebugAction),
    Symbol(ide::Feature),
    Refresh,
    Output,
    Panels,
    Editor,
    Assembly,
    Bytes,
    Overview,
    Terminal,
    RestartTerminal,
    StopTerminal,
    NextDocument,
    Compile,
    Relocate,
    Export,
}
const MENU_NAMES: [&str; 9] = [
    "File", "Edit", "View", "Navigate", "Terminal", "Binary", "Code", "Debug", "Build",
];
fn items(menu: usize) -> Vec<(&'static str, &'static str, Command)> {
    use Command::*;
    use EditCommand::Lines;
    match menu {
        0 => vec![
            ("New File", "Ctrl+N", New),
            ("Open File…", "Ctrl+O", Open),
            ("Quick Open…", "Ctrl+P", QuickOpen),
            ("Open Folder…", "", Folder),
            ("Inspect Binary…", "Ctrl+Shift+O", Inspect),
            ("Save", "Ctrl+S", Save),
            ("Save As…", "Ctrl+Shift+S", SaveAs),
            ("Close Document", "Ctrl+W", Close),
            ("Quit", "Ctrl+Q", Quit),
        ],
        1 => vec![
            ("Undo", "Ctrl+Z", Edit(EditCommand::Undo)),
            ("Redo", "Ctrl+Shift+Z", Edit(EditCommand::Redo)),
            ("Cut", "Ctrl+X", Edit(EditCommand::Cut)),
            ("Copy", "Ctrl+C", Edit(EditCommand::Copy)),
            ("Paste", "Ctrl+V", Edit(EditCommand::Paste)),
            (
                "Select Next Occurrence",
                "Ctrl+D",
                Edit(EditCommand::Cursor(ale_editor_core::AddCursor::NextMatch)),
            ),
            (
                "Add Cursor Above",
                "Ctrl+Alt+↑",
                Edit(EditCommand::Cursor(ale_editor_core::AddCursor::Above)),
            ),
            (
                "Add Cursor Below",
                "Ctrl+Alt+↓",
                Edit(EditCommand::Cursor(ale_editor_core::AddCursor::Below)),
            ),
            (
                "Clear Extra Cursors",
                "Esc",
                Edit(EditCommand::Cursor(ale_editor_core::AddCursor::Clear)),
            ),
            ("Select All", "Ctrl+A", Edit(EditCommand::SelectAll)),
            ("Find…", "Ctrl+F", Find),
            ("Search Workspace…", "Ctrl+Shift+F", FindWorkspace),
        ],
        2 => vec![
            ("Command Palette…", "Ctrl+Shift+P", Palette),
            ("Files Sidebar", "", Files),
            ("Refresh Files", "", Refresh),
            ("Git Changes", "", Git),
            ("Manage Extensions", "", Extensions),
            ("Output", "", Output),
            ("Toggle Bottom Panel", "Ctrl+B", Panels),
            ("Focus Editor", "Ctrl+Alt+E", Editor),
            ("Focus Terminal", "Ctrl+Alt+T", Terminal),
        ],
        3 => vec![
            ("Rename Symbol…", "F2", RenameSymbol),
            ("Start Language Server", "", StartLanguage),
            ("Autocomplete", "Ctrl+Space", Symbol(ide::Feature::Complete)),
            (
                "Document Outline",
                "Ctrl+Alt+O",
                Symbol(ide::Feature::Outline),
            ),
            (
                "Signature Help",
                "Ctrl+Shift+Space",
                Symbol(ide::Feature::Signature),
            ),
            ("Go to Definition", "F12", Symbol(ide::Feature::Definition)),
            (
                "Go to Implementation",
                "Ctrl+F12",
                Symbol(ide::Feature::Implementation),
            ),
            (
                "Find References",
                "Shift+F12",
                Symbol(ide::Feature::References),
            ),
            (
                "Hover Information",
                "Ctrl+Shift+H",
                Symbol(ide::Feature::Hover),
            ),
            ("Go to Line…", "Ctrl+G", Line),
            ("Next Match", "F3", NextMatch),
            ("Previous Match", "Shift+F3", PreviousMatch),
            ("Next Document", "Ctrl+Tab", NextDocument),
            ("Text", "Ctrl+1", Editor),
            ("Binary Overview", "Ctrl+2", Overview),
            ("Assembly", "Ctrl+3", Assembly),
            ("Bytes", "Ctrl+4", Bytes),
        ],
        4 => vec![
            ("Focus Terminal", "Ctrl+Alt+T", Terminal),
            ("Restart Shell", "", RestartTerminal),
            ("Stop Shell", "", StopTerminal),
        ],
        6 => vec![
            ("Format Document", "Alt+Shift+F", Format),
            ("Select Line", "Ctrl+L", Edit(Lines(LineCommand::Select))),
            ("Move Lines Up", "Alt+↑", Edit(Lines(LineCommand::MoveUp))),
            (
                "Move Lines Down",
                "Alt+↓",
                Edit(Lines(LineCommand::MoveDown)),
            ),
            (
                "Duplicate Lines Above",
                "Alt+Shift+↑",
                Edit(Lines(LineCommand::DuplicateAbove)),
            ),
            (
                "Duplicate Lines Below",
                "Alt+Shift+↓",
                Edit(Lines(LineCommand::DuplicateBelow)),
            ),
            (
                "Delete Lines",
                "Ctrl+Shift+K",
                Edit(Lines(LineCommand::Delete)),
            ),
            ("Indent Lines", "Ctrl+]", Edit(Lines(LineCommand::Indent))),
            ("Outdent Lines", "Ctrl+[", Edit(Lines(LineCommand::Outdent))),
            (
                "Toggle Line Comment",
                "Ctrl+/",
                Edit(Lines(LineCommand::ToggleComment)),
            ),
            (
                "Surround with Parentheses",
                "",
                Edit(EditCommand::Surround('(', ')')),
            ),
            (
                "Surround with Brackets",
                "",
                Edit(EditCommand::Surround('[', ']')),
            ),
            (
                "Surround with Braces",
                "",
                Edit(EditCommand::Surround('{', '}')),
            ),
        ],
        8 => vec![
            ("Build Project", "Ctrl+Shift+B", ProjectBuild),
            ("Run All Tests", "", ProjectTests),
            ("Next Build Diagnostic", "F8", Diagnostic),
            ("Cancel Build or Tests", "", ProjectStop),
        ],
        7 => vec![
            (
                "Program Arguments…",
                "",
                DebugTool(ide::DebugAction::Arguments),
            ),
            (
                "Toggle Stop on Entry",
                "",
                DebugTool(ide::DebugAction::StopOnEntry),
            ),
            (
                "Start / Continue",
                "F5",
                DebugTool(ide::DebugAction::Launch),
            ),
            (
                "Toggle Breakpoint",
                "F9",
                DebugTool(ide::DebugAction::Toggle),
            ),
            (
                "Edit Breakpoint Rule…",
                "",
                DebugTool(ide::DebugAction::EditBreakpoint),
            ),
            ("Pause", "F7", DebugTool(ide::DebugAction::Pause)),
            ("Step Over", "F6", DebugTool(ide::DebugAction::Over)),
            ("Step Into", "F11", DebugTool(ide::DebugAction::Into)),
            ("Step Out", "Shift+F11", DebugTool(ide::DebugAction::Out)),
            (
                "Stop Debugging",
                "Shift+F5",
                DebugTool(ide::DebugAction::Stop),
            ),
            (
                "Toggle Watch for Selection",
                "",
                DebugTool(ide::DebugAction::Watch),
            ),
        ],
        _ => vec![
            ("Compile Recovered C / Cancel", "", Compile),
            ("Toggle Relocated Replacement", "", Relocate),
            ("Export Copy…", "", Export),
        ],
    }
}
impl AppShell {
    pub(super) fn dismiss_transient(&mut self, cx: &mut Context<Self>) {
        self.commands.bar = None;
        self.commands.palette.visible = false;
        self.commands.menu = None;
        self.commands.generation = self.commands.generation.wrapping_add(1);
        cx.notify();
    }
    pub(super) fn open_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands.menu.is_none() && !self.commands.palette.visible {
            self.commands.return_focus = window.focused(cx);
        }
        self.commands.palette.visible = false;
        self.commands.menu = Some(index);
        self.commands.selected = 0;
        self.commands.focus.focus(window, cx);
        cx.notify();
    }
    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commands.palette.visible = false;
        self.commands.menu = None;
        if let Some(focus) = self.commands.return_focus.take() {
            focus.focus(window, cx);
        } else {
            self.focus_active(window, cx);
        }
        cx.notify();
    }
    pub(super) fn open_bar(&mut self, bar: Bar, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.systems_active = false;
        if self.commands.bar != Some(bar) {
            let text = match bar {
                Bar::Find => self.commands.find_query.clone(),
                Bar::DebugArguments => self.debug_arguments(),
                Bar::BreakpointRule => self.breakpoint_rule(),
                _ => String::new(),
            };
            self.commands.input.update(cx, |input, cx| {
                input.load(ale_editor_core::EditorBuffer::with_text(&text), cx);
                if matches!(bar, Bar::DebugArguments | Bar::BreakpointRule) {
                    input.select_range(0..text.chars().count(), cx);
                }
            });
        }
        self.commands.bar = Some(bar);
        self.commands
            .input
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }
    pub(super) fn run_command_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.commands.bar {
            Some(Bar::BreakpointRule) => {
                if self.save_breakpoint_rule(&self.commands.input.read(cx).text(), cx) {
                    self.commands.bar = None;
                    self.focus_active(window, cx);
                }
                cx.notify();
            }
            Some(Bar::DebugArguments) => {
                if self.set_debug_arguments(&self.commands.input.read(cx).text()) {
                    self.commands.bar = None;
                    self.focus_active(window, cx);
                }
                cx.notify();
            }
            Some(Bar::Rename) => {
                self.commands.bar = None;
                self.focus_active(window, cx);
                self.request_rename(self.commands.input.read(cx).text(), cx);
            }
            Some(Bar::Find) => self.find_match(false, cx),
            Some(Bar::Line) => {
                let text = self.commands.input.read(cx).text();
                let (line, column) = text.trim().split_once(':').unwrap_or((text.trim(), "1"));
                match (line.parse::<usize>(), column.parse::<usize>()) {
                    (Ok(line), Ok(column))
                        if column > 0 && line > 0 && line <= self.editor.read(cx).line_count() =>
                    {
                        self.editor.update(cx, |editor, cx| {
                            editor.go_to_location(line - 1, column - 1, cx)
                        });
                        self.commands.bar = None;
                        self.focus_active(window, cx);
                    }
                    _ => {
                        self.status = format!(
                            "Enter a line from 1 to {}, optionally followed by :column.",
                            self.editor.read(cx).line_count()
                        )
                    }
                }
                cx.notify();
            }
            None => {}
        }
    }
    pub(super) fn find_match(&mut self, backwards: bool, cx: &mut Context<Self>) {
        if self.systems_active || self.commands.searching {
            return;
        }
        let input = self.commands.input.clone();
        let input_active = self.commands.bar == Some(Bar::Find);
        let query = if input_active {
            input.read(cx).text()
        } else {
            self.commands.find_query.clone()
        };
        self.commands.find_query = query.clone();
        if query.is_empty() {
            self.status = "Enter literal text to find.".into();
            cx.notify();
            return;
        }
        let input_revision = input.read(cx).content_revision();
        let editor = self.editor.clone();
        let revision = editor.read(cx).content_revision();
        let selection = editor.read(cx).selection().range();
        let origin = selection.clone();
        let snapshot = editor.read(cx).snapshot();
        self.commands.generation = self.commands.generation.wrapping_add(1);
        let generation = self.commands.generation;
        self.commands.searching = true;
        let work = cx
            .background_executor()
            .spawn(async move { snapshot.navigate_literal(&query, origin, backwards) });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |this, cx| {
                this.commands.searching = false;
                if this.commands.generation != generation {
                    return;
                }
                if this.editor.entity_id() != editor.entity_id()
                    || editor.read(cx).selection().range() != selection
                    || editor.read(cx).content_revision() != revision
                    || (input_active && input.read(cx).content_revision() != input_revision)
                {
                    return;
                }
                if let Some(hit) = found {
                    editor.update(cx, |editor, cx| editor.select_range(hit.range, cx));
                    this.status = format!("Match {} of {}", hit.ordinal, hit.total);
                } else {
                    this.status = "No matches".into();
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn execute_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        use Command::*;
        match command {
            New => {
                if self.fresh_document(cx) {
                    self.show_editor(window, cx);
                }
            }
            Open => self.request_open(window, cx),
            Folder => self.choose_folder(window, cx),
            Inspect => self.request_inspect(window, cx),
            Save => self.save_active(false, window, cx),
            SaveAs => self.save_active(true, window, cx),
            Close => self.close_document(window, cx),
            Quit => self.request_replace(Intent::Close, window, cx),
            Edit(command) => {
                if self
                    .commands
                    .input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                {
                    self.commands
                        .input
                        .update(cx, |e, cx| e.edit_command(command, cx));
                } else if self.systems_active {
                    if let Some(w) = &self.workbench {
                        w.update(cx, |w, cx| w.edit_command(command, window, cx));
                    }
                } else if self.editor.read(cx).focus_handle(cx).is_focused(window) {
                    self.editor.update(cx, |e, cx| e.edit_command(command, cx));
                }
            }
            Find => self.open_bar(Bar::Find, window, cx),
            Line => self.open_bar(Bar::Line, window, cx),
            Format => self.format_document(window, cx),
            Palette => self.open_palette(window, cx),
            QuickOpen => self.show_file_picker(window, cx),
            FindWorkspace => self.show_workspace_search(window, cx),
            NextMatch => self.find_match(false, cx),
            PreviousMatch => self.find_match(true, cx),
            Extensions => {
                self.panel = Panel::Extensions;
                self.panels_visible = true;
                cx.notify();
            }
            Transform(generation, package, item) => {
                self.run_transform(generation, package, item, window, cx)
            }
            Snippet(generation, package, item) => {
                self.insert_snippet(generation, package, item, window, cx)
            }
            Git => self.git_refresh(cx),
            ProjectBuild => self.request_project(project::Action::Build, window, cx),
            ProjectTests => self.request_project(project::Action::TestAll, window, cx),
            ProjectStop => self.cancel_project(cx),
            Diagnostic => self.next_diagnostic(window, cx),
            DebugTool(action) => self.debug_action(action, window, cx),
            RenameSymbol => self.open_bar(Bar::Rename, window, cx),
            StartLanguage => self.start_language(window, cx),
            Symbol(feature) => self.language_request(feature, window, cx),
            Files => {
                self.explorer_visible = !self.explorer_visible;
                self.schedule_session_checkpoint(cx);
            }
            Refresh => {
                let paths = self.explorer_tree.refresh();
                self.load_folders(paths, window, cx);
            }
            Output => {
                self.panel = Panel::Output;
                self.panels_visible = true;
                self.schedule_session_checkpoint(cx);
            }
            Panels => {
                self.panels_visible = !self.panels_visible;
                self.schedule_session_checkpoint(cx);
            }
            Editor => self.show_editor(window, cx),
            Assembly => self.show_systems(Lens::Assembly, window, cx),
            Bytes => self.show_systems(Lens::Bytes, window, cx),
            Overview => self.show_systems(Lens::Overview, window, cx),
            Terminal => self.show_terminal(window, cx),
            RestartTerminal => {
                if let Some(t) = &self.terminal {
                    self.panels_visible = true;
                    self.panel = Panel::Terminal;
                    t.update(cx, |t, cx| t.restart(window, cx));
                } else {
                    self.show_terminal(window, cx);
                }
            }
            StopTerminal => {
                if let Some(t) = &self.terminal {
                    t.update(cx, |t, cx| t.stop(cx));
                }
            }
            NextDocument => {
                self.next_document(window, cx);
            }
            Compile => {
                self.compile_replacement(cx);
                self.focus_active(window, cx);
            }
            Relocate => {
                if let Some(w) = &self.workbench {
                    w.update(cx, |w, cx| w.toggle_relocated_mode(cx));
                    self.status = if w.read(cx).relocated_mode() {
                        "Relocated replacement enabled. Review the supported ELF and ABI limits."
                    } else {
                        "Fixed-span replacement: the function must fit its original space."
                    }
                    .into();
                }
            }
            Export => self.request_export(window, cx),
        }
        cx.notify();
    }
    pub(super) fn menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.commands.menu else {
            return;
        };
        let count = items(menu).len();
        match event.keystroke.key.as_str() {
            "escape" => self.close_menu(window, cx),
            "down" => self.commands.selected = (self.commands.selected + 1) % count,
            "up" => self.commands.selected = (self.commands.selected + count - 1) % count,
            "right" => self.open_menu((menu + 1) % MENU_NAMES.len(), window, cx),
            "left" => self.open_menu((menu + MENU_NAMES.len() - 1) % MENU_NAMES.len(), window, cx),
            "enter" => self.execute_command(items(menu)[self.commands.selected].2, window, cx),
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }
    pub(super) fn menu_bar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .h(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(0x2a313c))
            .bg(rgb(0x15191f))
            .children(MENU_NAMES.iter().enumerate().map(|(index, name)| {
                div()
                    .id(("menu", index))
                    .h_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(self.commands.menu == Some(index), |v| v.bg(rgb(0x233044)))
                    .child(*name)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.commands.menu == Some(index) {
                            this.close_menu(window, cx);
                        } else {
                            this.open_menu(index, window, cx);
                        }
                    }))
            }))
    }
    pub(super) fn menu_popup(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let offsets = [0., 48., 98., 150., 231., 310., 370., 422., 484.];
        div()
            .absolute()
            .top(px(28.0))
            .left(px(offsets[index]))
            .w(px(300.0))
            .p_1()
            .bg(rgb(0x1b2028))
            .border_1()
            .border_color(rgb(0x465064))
            .shadow_lg()
            .occlude()
            .track_focus(&self.commands.focus)
            .key_context("EditorMenu")
            .on_key_down(cx.listener(Self::menu_key))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_menu(window, cx)))
            .children(
                items(index)
                    .into_iter()
                    .enumerate()
                    .map(|(row, (label, key, command))| {
                        let label = if matches!(command, Command::Relocate) {
                            format!(
                                "Relocated Replacement: {}",
                                if self
                                    .workbench
                                    .as_ref()
                                    .is_some_and(|w| w.read(cx).relocated_mode())
                                {
                                    "On"
                                } else {
                                    "Off"
                                }
                            )
                        } else {
                            label.to_owned()
                        };
                        let key = if cfg!(target_os = "macos") {
                            key.replace("Ctrl", "Cmd")
                        } else {
                            key.into()
                        };
                        div()
                            .id(("menu-row", row))
                            .h(px(26.0))
                            .px_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .when(row == self.commands.selected, |v| v.bg(rgb(0x233044)))
                            .hover(|v| v.bg(rgb(0x233044)))
                            .child(label)
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(rgb(0x8590a3))
                                    .child(key),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.execute_command(command, window, cx)
                            }))
                    }),
            )
    }
    pub(super) fn command_bar(&self, bar: Bar) -> Div {
        div()
            .h(px(30.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(rgb(0x2a313c))
            .bg(rgb(0x15191f))
            .child(match bar {
                Bar::BreakpointRule => "Breakpoint",
                Bar::DebugArguments => "Arguments",
                Bar::Rename => "New name",
                Bar::Find => "Find",
                Bar::Line => "Line",
            })
            .child(
                div()
                    .w(px(280.0))
                    .h(px(24.0))
                    .child(self.commands.input.clone()),
            )
            .child(div().text_size(px(11.0)).text_color(rgb(0x8590a3)).child(
                if bar == Bar::BreakpointRule {
                    "if x > 0  ·  hit 3  ·  log x = {x}  ·  blank to stop every time"
                } else if bar == Bar::DebugArguments {
                    "Quote values with spaces · Enter to save · Esc cancel"
                } else if bar == Bar::Rename {
                    "Enter to preview symbol rename · Esc cancel"
                } else if bar == Bar::Find {
                    "Enter / F3 next · Shift+F3 previous · Esc close"
                } else {
                    "Line or line:column · Enter to go · Esc cancel"
                },
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    #[gpui::test]
    fn find_wraps_without_edits_and_remains_available_after_escape(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("λ one λ two");
        let revision = cx.update(|_, cx| shell.read(cx).editor.read(cx).content_revision());
        cx.dispatch_action(Find);
        cx.simulate_input("λ");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).selection().range(), 0..1));
        cx.dispatch_action(FindNext);
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).selection().range(), 6..7));
        cx.simulate_keystrokes("escape");
        cx.dispatch_action(FindNext);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let s = shell.read(cx);
            let e = s.editor.read(cx);
            assert_eq!(e.selection().range(), 0..1);
            assert_eq!(e.content_revision(), revision);
            assert!(s.commands.bar.is_none());
        });
    }
    #[gpui::test]
    fn stale_search_cannot_select_text_in_another_document(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("needle");
        cx.dispatch_action(Find);
        cx.simulate_input("needle");
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.find_match(false, cx);
                assert!(s.fresh_document(cx));
                s.show_editor(window, cx);
            })
        });
        cx.simulate_input("different");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let e = shell.read(cx).editor.read(cx);
            assert_eq!(e.text(), "different");
            assert_eq!(e.selection().range(), 9..9);
        });
    }
    #[gpui::test]
    fn goto_column_counts_scalars_and_rejects_zero(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("aaa\nλ🙂b");
        cx.dispatch_action(GoToLine);
        cx.simulate_input("2:0");
        cx.simulate_keystrokes("enter ctrl-a");
        cx.simulate_input("2:3");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("!");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).text(), "aaa\nλ🙂!b"));
    }
    #[gpui::test]
    fn goto_validates_one_based_lines_and_menu_escape_restores_focus(cx: &mut TestAppContext) {
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("first\nsecond\nthird");
        cx.dispatch_action(GoToLine);
        cx.simulate_input("0");
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).cursor().line, 2));
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("2");
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| assert_eq!(shell.read(cx).editor.read(cx).cursor().line, 1));
        cx.dispatch_action(OpenMenu);
        cx.simulate_keystrokes("right down escape");
        cx.simulate_input("X");
        cx.update(|_, cx| {
            let s = shell.read(cx);
            assert!(s.commands.menu.is_none());
            assert_eq!(s.editor.read(cx).text(), "first\nXsecond\nthird");
        });
    }
}
