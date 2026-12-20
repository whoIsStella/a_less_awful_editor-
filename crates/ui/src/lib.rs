mod commands;
mod decompiler;
mod documents;
mod explorer;
mod host_tool;
mod ide;
mod multi_open;
mod persistence;
mod project;
pub mod prompts;
mod quick_open;
mod recompiler;
mod save_trace;
mod session_store;
mod session_ui;
mod systems;
mod systems_io;
mod systems_shell;
mod terminal;
mod workspace_replace;
mod workspace_search;
mod workspace_search_ui;

/// Keep application shortcuts from preempting input to a focused terminal.
pub fn init_terminal_keymap(cx: &mut gpui::App) {
    terminal::init_keymap(cx);
}

use ale_editor_core::TextSnapshot;
use ale_editor_view::EditorView;
use gpui::{
    Context, Div, Entity, Focusable, IntoElement, PathPromptOptions, PromptButton, PromptLevel,
    Render, Window, actions, div, prelude::*, px, rgb,
};
use persistence::{DiskVersion, Loaded, SaveError};
use save_trace::{SaveOperationId, SaveTrace, SaveTraceEvent};
use std::path::PathBuf;
use systems::{Lens, Workbench};
use systems_shell::BinaryIntent;

/// An explicit document or folder request; opening it does not run its contents.
#[derive(Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Text(PathBuf),
    Binary(PathBuf),
    Folder(PathBuf),
}

actions!(
    document,
    [
        Open,
        OpenFolder,
        Save,
        SaveAs,
        Close,
        Quit,
        InspectBinary,
        ShowEditor,
        ShowAssembly,
        ShowBytes,
        ShowOverview,
        TogglePanels,
        NewDocument,
        Find,
        QuickOpen,
        CommandPalette,
        FormatDocument,
        BuildProject,
        NextBuildDiagnostic,
        CompleteWord,
        DebugLaunch,
        ToggleBreakpoint,
        DebugPause,
        StepOver,
        StepInto,
        StepOut,
        DebugStop,
        WatchSelection,
        RenameSymbol,
        DocumentOutline,
        SymbolDefinition,
        SymbolImplementation,
        SignatureHelp,
        SymbolReferences,
        SymbolHover,
        FindWorkspace,
        FindNext,
        FindPrevious,
        GoToLine,
        FocusEditor,
        FocusTerminal,
        NextDocument,
        OpenMenu
    ]
);

#[derive(Clone)]
struct ReplacementTarget {
    workbench: gpui::EntityId,
    binary_revision: u64,
    site: ale_systems_core::recompile::ReplacementSite,
}

enum Intent {
    Open(Box<Loaded>),
    Source(Box<Loaded>, usize),
    RecoveredC(String, ReplacementTarget),
    Close,
    CloseDocument,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Build,
    Extensions,
    Git,
    Language,
    Debug,
    Terminal,
    Output,
}

impl Panel {
    fn label(self) -> &'static str {
        match self {
            Self::Build => "BUILD",
            Self::Extensions => "EXTENSIONS",
            Self::Git => "GIT",
            Self::Language => "LANGUAGE",
            Self::Debug => "DEBUG",
            Self::Terminal => "TERMINAL",
            Self::Output => "OUTPUT",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Build | Self::Git | Self::Debug | Self::Language | Self::Extensions => "",
            Self::Terminal => "Select Terminal to start a shell.",
            Self::Output => "Open: Ctrl+O | Find: Ctrl+F | Go to line: Ctrl+G | Menus: F10",
        }
    }
}

pub struct AppShell {
    editor: Entity<EditorView>,
    documents: Vec<documents::Document>,
    document_order: Vec<gpui::EntityId>,
    quit_approvals: Vec<(gpui::EntityId, u64)>,
    commands: commands::CommandState,
    ide: ide::Ide,
    project: project::Project,
    extensions: ide::Extensions,
    session: session_ui::SessionState,
    quick_open: quick_open::FilePicker,
    workspace_search: workspace_search_ui::SearchState,
    panel: Panel,
    terminal: Option<Entity<terminal::Terminal>>,
    explorer_visible: bool,
    explorer_tree: explorer::Tree,
    explorer_selected: Option<PathBuf>,
    path: Option<PathBuf>,
    disk: Option<DiskVersion>,
    replacement_target: Option<ReplacementTarget>,
    busy: bool,
    pending: Option<Intent>,
    save_trace: SaveTrace,
    active_save: Option<SaveOperationId>,
    save_observation: u64,
    #[cfg(test)]
    fail_next_directory_sync: bool,
    status: String,
    workbench: Option<Entity<Workbench>>,
    systems_active: bool,
    panels_visible: bool,
    binary_pending: Option<BinaryIntent>,
    close_text_revision: Option<u64>,
    close_binary_revision: Option<(gpui::EntityId, u64)>,
}

impl AppShell {
    /// Use the same bounded loaders and document guards as the interactive commands.
    pub fn open_target(&mut self, target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let path = match &target {
            OpenTarget::Text(path) | OpenTarget::Binary(path) | OpenTarget::Folder(path) => path,
        };
        // Keep the real path: canonicalizing would bypass the loaders' symlink checks.
        let path = if path.is_absolute() {
            path.clone()
        } else {
            match std::env::current_dir() {
                Ok(cwd) => cwd.join(path),
                Err(error) => {
                    self.failure(
                        format!("Could not resolve the working directory: {error}"),
                        window,
                        cx,
                    );
                    return;
                }
            }
        };
        match target {
            OpenTarget::Text(_) => self.open_text_path(path, window, cx),
            OpenTarget::Binary(_) => self.inspect_path(path, window, cx),
            OpenTarget::Folder(_) => self.select_folder(path, window, cx),
        }
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::watch_tool_exit(cx);
        let editor = cx.new(|cx| EditorView::new("", cx));
        editor.read(cx).focus_handle(cx).focus(window, cx);
        cx.observe(&editor, |this, _, cx| {
            this.schedule_session_checkpoint(cx);
            cx.notify();
        })
        .detach();
        let quick_open = quick_open::FilePicker::new(window, cx);
        let workspace_search = workspace_search_ui::SearchState::new(cx);
        for input in [
            &workspace_search.query,
            &workspace_search.include,
            &workspace_search.exclude,
        ] {
            cx.subscribe(input, |this, _, _: &ale_editor_view::Submit, cx| {
                this.run_workspace_search(cx);
            })
            .detach();
        }
        for (index, input) in [
            &workspace_search.query,
            &workspace_search.include,
            &workspace_search.exclude,
            &workspace_search.replacement,
        ]
        .into_iter()
        .enumerate()
        {
            cx.observe(input, move |this, input, cx| {
                let revision = input.read(cx).content_revision();
                if this.workspace_search.input_revisions[index] != revision {
                    this.workspace_search.input_revisions[index] = revision;
                    this.cancel_workspace_search();
                    if index != 3 {
                        this.workspace_search.report = None;
                    }
                    this.workspace_search.clear_preview();
                    cx.notify();
                }
            })
            .detach();
        }
        let commands = commands::CommandState::new(cx);
        cx.on_blur(
            &commands.palette.input.read(cx).focus_handle(cx),
            window,
            |shell, _, cx| {
                if shell.commands.palette.visible {
                    shell.commands.palette.visible = false;
                    shell.commands.return_focus = None;
                    cx.notify();
                }
            },
        )
        .detach();
        cx.subscribe_in(&commands.palette.input, window, |this, _, _, window, cx| {
            this.submit_palette(window, cx)
        })
        .detach();
        cx.subscribe_in(&commands.input, window, |this, _, _, window, cx| {
            this.run_command_input(window, cx)
        })
        .detach();
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // GPUI 0.2.2's X11 close callback still holds the platform state
            // borrow. Quit (and prompts) must run after that callback unwinds;
            // defer() would flush inside the same update and is too early.
            let shell = shell.clone();
            window
                .spawn(cx, async move |cx| {
                    let _ = shell.update_in(cx, |this, window, cx| {
                        this.request_replace(Intent::Close, window, cx)
                    });
                })
                .detach();
            false
        });
        Self {
            document_order: vec![editor.entity_id()],
            editor,
            documents: Vec::new(),
            quit_approvals: Vec::new(),
            commands,
            ide: Default::default(),
            project: Default::default(),
            extensions: Default::default(),
            session: session_ui::SessionState::new(cx),
            quick_open,
            workspace_search,
            panel: Panel::Output,
            terminal: None,
            explorer_visible: false,
            explorer_tree: explorer::Tree::default(),
            explorer_selected: None,
            path: None,
            disk: None,
            replacement_target: None,
            busy: false,
            pending: None,
            save_trace: SaveTrace::from_environment(),
            active_save: None,
            save_observation: 0,
            #[cfg(test)]
            fail_next_directory_sync: false,
            status: "Untitled - not saved to disk".into(),
            workbench: None,
            systems_active: false,
            panels_visible: false,
            binary_pending: None,
            close_text_revision: None,
            close_binary_revision: None,
        }
    }

    fn finish(&mut self, message: impl Into<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = false;
        self.status = message.into();
        self.focus_active(window, cx);
        cx.notify();
    }

    fn trace_save(&mut self, cx: &Context<Self>, event: SaveTraceEvent) {
        if let Some(operation) = self.active_save {
            self.save_trace
                .record(operation, self.editor.read(cx).content_revision(), event);
        }
    }

    fn save_callback_is_current(&self, operation: Option<SaveOperationId>) -> bool {
        operation.is_none() || self.active_save == operation
    }

    fn cancel(&mut self, message: impl Into<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.trace_save(cx, SaveTraceEvent::Cancelled);
        self.active_save = None;
        self.pending = None;
        self.binary_pending = None;
        self.close_text_revision = None;
        self.close_binary_revision = None;
        self.quit_approvals.clear();
        self.finish(message, window, cx);
    }

    fn failure(&mut self, message: impl Into<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.trace_save(cx, SaveTraceEvent::Failed);
        self.panel = Panel::Output;
        self.cancel(message, window, cx);
    }

    fn request_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = "Choose a UTF-8 file...".into();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open file".into()),
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let path = match picker.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => paths.into_iter().next().unwrap(),
                Ok(Ok(_)) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.cancel("Open cancelled", window, cx)
                    });
                    return;
                }
                result => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.failure(
                            format!("Could not open file dialog: {result:?}"),
                            window,
                            cx,
                        )
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.open_text_path(path, window, cx);
            });
        })
        .detach();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        this.select_folder(paths[0].clone(), window, cx);
                    }
                    Ok(Ok(_)) => this.cancel("Folder selection cancelled", window, cx),
                    error => this.failure(format!("Folder dialog failed: {error:?}"), window, cx),
                }
            });
        })
        .detach();
    }

    fn select_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.project = project::Project::default();
        self.ide.reset_folder();
        self.begin_session(path.clone(), window, cx);
        if let Some(terminal) = &self.terminal {
            terminal.update(cx, |terminal, _| {
                terminal.set_restart_directory(path.clone())
            });
        }
        self.cancel_workspace_search();
        self.workspace_search.report = None;
        self.quick_open.close();
        self.explorer_tree.reset(path.clone());
        self.explorer_selected = None;
        self.explorer_visible = true;
        self.load_folder(path, window, cx);
    }

    fn load_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.load_folders(vec![path], window, cx);
    }

    fn load_folders(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.explorer_tree.root.clone() else {
            return;
        };
        let requests: Vec<_> = paths
            .into_iter()
            .filter_map(|path| self.explorer_tree.begin(&path).map(|token| (path, token)))
            .collect();
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            requests
                .into_iter()
                .map(|(path, token)| {
                    let result = explorer::list(&root, &path);
                    (path, token, result)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let results = work.await;
            let _ = this.update_in(cx, |this, _, cx| {
                for (path, token, result) in results {
                    this.explorer_tree.finish(&path, token, result);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_text_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = "Opening file...".into();
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { persistence::load(&path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(loaded) => this.open_document(loaded, None, window, cx),
                    Err(error) => this.failure(format!("Open failed: {error}"), window, cx),
                }
            });
        })
        .detach();
    }

    fn request_replace(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let close_approved = matches!(intent, Intent::Close)
            && self.close_text_revision == Some(self.editor.read(cx).content_revision());
        if !matches!(intent, Intent::Close) {
            self.close_text_revision = None;
            self.close_binary_revision = None;
        }
        if !self.editor.read(cx).is_dirty() || close_approved {
            self.apply_intent(intent, window, cx);
            return;
        }
        self.busy = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            "Save changes before continuing?",
            Some("Unsaved changes will be lost if you discard them."),
            &[
                PromptButton::Ok("Save".into()),
                PromptButton::Other("Discard".into()),
                PromptButton::Cancel("Cancel".into()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match answer {
                    Ok(0) => {
                        this.pending = Some(intent);
                        this.request_save(false, window, cx);
                    }
                    Ok(1) => this.apply_intent(intent, window, cx),
                    _ => this.cancel("Cancelled - document retained", window, cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_intent(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        match intent {
            Intent::Close => self.continue_quit(window, cx),
            Intent::CloseDocument => self.discard_active_document(window, cx),
            Intent::RecoveredC(text, target) => {
                if !self.workbench.as_ref().is_some_and(|w| {
                    w.entity_id() == target.workbench
                        && w.read(cx).target_epoch() == target.binary_revision
                }) {
                    self.cancel(
                        "Binary changed; decompile the current snapshot again. Text retained.",
                        window,
                        cx,
                    );
                    return;
                }
                if let Some(w) = &self.workbench {
                    w.update(cx, |w, _| w.invalidate_compilation());
                }
                self.path = None;
                self.disk = None;
                self.editor.update(cx, |editor, cx| {
                    editor.load(ale_editor_core::EditorBuffer::with_text(&text), cx)
                });
                self.replacement_target = Some(target);
                self.systems_active = false;
                self.finish("Edit recovered C, keep the original calling convention/signature, then Compile C. Save As can retain the C source separately.",window,cx);
            }
            Intent::Open(_) | Intent::Source(_, _) => {
                self.replacement_target = None;
                if let Some(w) = &self.workbench {
                    w.update(cx, |w, _| w.invalidate_compilation());
                }
                let (loaded, line) = match intent {
                    Intent::Open(loaded) => (loaded, None),
                    Intent::Source(loaded, line) => (loaded, Some(line)),
                    _ => unreachable!(),
                };
                let Loaded {
                    path,
                    buffer,
                    version,
                } = *loaded;
                self.path = Some(path);
                self.disk = Some(version);
                self.editor.update(cx, |editor, cx| editor.load(buffer, cx));
                if let Some(line) = line {
                    self.editor
                        .update(cx, |editor, cx| editor.go_to_line(line, cx));
                }
                self.systems_active = false;
                self.finish("Opened", window, cx);
            }
        }
    }

    fn request_save(&mut self, save_as: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.active_save = Some(
            self.save_trace
                .begin(self.editor.read(cx).content_revision()),
        );
        if !save_as && let Some(path) = self.path.clone() {
            let snapshot = self.editor.update(cx, |editor, _| editor.save_snapshot());
            self.trace_save(cx, SaveTraceEvent::SnapshotCaptured);
            self.write_snapshot(path, snapshot, self.disk.clone(), None, window, cx);
            return;
        }
        let directory = self
            .path
            .as_ref()
            .and_then(|path| path.parent())
            .unwrap_or(std::path::Path::new("."));
        let recovered_name = self
            .replacement_target
            .as_ref()
            .map(|target| format!("{}.c", target.site.name));
        let name = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .or(recovered_name.as_deref())
            .unwrap_or("Untitled.txt");
        let picker = cx.prompt_for_new_path(directory, Some(name));
        self.status = "Choose a save destination...".into();
        cx.notify();
        let operation = self.active_save;
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.save_callback_is_current(operation) {
                    return;
                }
                match result {
                    Ok(Ok(Some(path))) => {
                        let snapshot = this.editor.update(cx, |editor, _| editor.save_snapshot());
                        // Always create-only first, even if a platform picker already asked.
                        this.trace_save(cx, SaveTraceEvent::SnapshotCaptured);
                        this.write_snapshot(path, snapshot, None, None, window, cx);
                    }
                    Ok(Ok(None)) => this.cancel("Save cancelled - document retained", window, cx),
                    error => {
                        this.failure(format!("Could not open save dialog: {error:?}"), window, cx)
                    }
                }
            });
        })
        .detach();
    }

    fn write_snapshot(
        &mut self,
        path: PathBuf,
        snapshot: TextSnapshot,
        expected: Option<DiskVersion>,
        observation: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .documents
            .iter()
            .any(|d| d.path.as_ref() == Some(&path))
        {
            self.failure(
                "That file is already open in another tab. Switch to its tab to save it.",
                window,
                cx,
            );
            return;
        }
        self.trace_save(cx, SaveTraceEvent::WriteStarted { observation });
        self.status = "Saving snapshot...".into();
        cx.notify();
        let worker_path = path.clone();
        let worker_snapshot = snapshot.clone();
        let operation = self.active_save;
        #[cfg(test)]
        let fail_sync = std::mem::take(&mut self.fail_next_directory_sync);
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if fail_sync {
                return persistence::save_with_directory_sync(
                    &worker_path,
                    &worker_snapshot,
                    expected.as_ref(),
                    || {},
                    |_| Err(std::io::Error::other("injected directory sync failure")),
                );
            }
            persistence::save(&worker_path, &worker_snapshot, expected.as_ref())
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.save_callback_is_current(operation) {
                    return;
                }
                match result {
                    Ok(version) => {
                        this.trace_save(cx, SaveTraceEvent::WriteAcknowledged);
                        if let Some(previous) = this.path.replace(path) {
                            this.clear_recovery_conflict(&previous);
                        }
                        this.disk = Some(version);
                        this.editor
                            .update(cx, |editor, cx| editor.mark_saved(&snapshot, cx));
                        let message = if this.editor.read(cx).is_dirty() {
                            "Snapshot saved; newer edits remain unsaved"
                        } else {
                            "Saved"
                        };
                        this.finish(message, window, cx);
                        if let Some(intent) = this.pending.take() {
                            this.trace_save(cx, SaveTraceEvent::PendingIntentApplied);
                            this.active_save = None;
                            match intent {
                                Intent::Open(loaded) => {
                                    // A save may have changed the very file being opened.
                                    // Refresh it, then recheck edits made during either I/O.
                                    this.reload_for_open(loaded.path, None, window, cx);
                                }
                                Intent::Source(loaded, line) => {
                                    this.reload_for_open(loaded.path, Some(line), window, cx)
                                }
                                intent @ (Intent::Close
                                | Intent::CloseDocument
                                | Intent::RecoveredC(..)) => {
                                    this.request_replace(intent, window, cx)
                                }
                            }
                        }
                        this.active_save = None;
                    }
                    Err(SaveError::Failed(error)) => {
                        this.failure(format!("Save failed: {error}"), window, cx)
                    }
                    Err(SaveError::Conflict(observed)) => {
                        this.save_observation = this.save_observation.saturating_add(1);
                        let observation = this.save_observation;
                        this.trace_save(cx, SaveTraceEvent::ConflictObserved { observation });
                        this.confirm_overwrite(path, snapshot, observed, observation, window, cx)
                    }
                }
            });
        })
        .detach();
    }

    fn reload_for_open(
        &mut self,
        path: PathBuf,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        let work = cx
            .background_executor()
            .spawn(async move { persistence::load(&path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(loaded) => this.request_replace(
                        match line {
                            Some(line) => Intent::Source(Box::new(loaded), line),
                            None => Intent::Open(Box::new(loaded)),
                        },
                        window,
                        cx,
                    ),
                    Err(error) => {
                        this.failure(format!("Open failed after save: {error}"), window, cx)
                    }
                }
            });
        })
        .detach();
    }

    fn confirm_overwrite(
        &mut self,
        path: PathBuf,
        snapshot: TextSnapshot,
        observed: Option<DiskVersion>,
        observation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trace_save(cx, SaveTraceEvent::PromptPresented { observation });
        let answer = window.prompt(PromptLevel::Warning, "Destination exists or changed outside the editor",
            Some(&format!("{}\nOverwrite with the captured buffer snapshot? Cancel keeps your document and the disk file.", path.display())),
            &[PromptButton::Cancel("Cancel".into()), PromptButton::Other("Overwrite".into())], cx);
        let operation = self.active_save;
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.save_callback_is_current(operation) {
                    return;
                }
                if let Ok(index) = answer {
                    this.trace_save(cx, SaveTraceEvent::ResponseSelected { index, observation });
                }
                if matches!(answer, Ok(1)) {
                    this.write_snapshot(path, snapshot, observed, Some(observation), window, cx);
                } else {
                    this.cancel("Save cancelled - document retained", window, cx);
                }
            });
        })
        .detach();
    }
    fn compile_replacement(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(target) = self.replacement_target.clone() else {
            return;
        };
        let Some(workbench) = self.workbench.clone() else {
            return;
        };
        if workbench.read(cx).is_compiling() {
            workbench.update(cx, |w, _| w.invalidate_compilation());
            self.status = "C compilation cancelled; documents retained.".into();
            cx.notify();
            return;
        }
        if workbench.entity_id() != target.workbench
            || workbench.read(cx).target_epoch() != target.binary_revision
        {
            self.status="The target binary changed. Decompile its current snapshot and edit that recovered C.".into();
            cx.notify();
            return;
        }
        self.editor.update(cx, |editor, _| {
            editor.save_snapshot();
        });
        workbench.update(cx, |w, cx| {
            w.compile_replacement(target.site, self.editor.clone(), cx)
        });
        self.systems_active = true;
        cx.notify();
    }
    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panels_visible = true;
        self.panel = Panel::Terminal;
        self.session.active_pane = "terminal".into();
        self.schedule_session_checkpoint(cx);
        if self.terminal.is_none() {
            let directory = self
                .explorer_tree
                .root
                .clone()
                .or_else(|| {
                    self.path
                        .as_ref()
                        .and_then(|p| p.parent())
                        .map(|p| p.to_path_buf())
                })
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            self.terminal = Some(cx.new(|cx| terminal::Terminal::new(directory, window, cx)));
        } else if let Some(terminal) = &self.terminal {
            terminal.read(cx).focus_handle(cx).focus(window, cx);
        }

        cx.notify();
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.check_popup(window, cx);
        self.watch_editor_focus(window, cx);
        let position = self.editor.read(cx).cursor();
        let text_dirty = self.editor.read(cx).is_dirty();
        let text_name = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| {
                self.replacement_target
                    .as_ref()
                    .map(|target| format!("{}.c", target.site.name))
            })
            .unwrap_or_else(|| "Untitled".into());
        let language = self.extensions.grammar(&text_name);
        let diagnostics = self.diagnostic_ranges(cx);
        let (points, line) = self.debug_markers();
        self.editor.update(cx, |editor, _| {
            editor.set_syntax(language);
            editor.debug_markers(points, line);
            editor.set_diagnostics(diagnostics);
        });
        let binary = self.workbench.as_ref().map(|workbench| {
            let workbench = workbench.read(cx);
            let name = workbench
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| workbench.path.display().to_string());
            (name, workbench.is_dirty(), workbench.offset)
        });
        let (active_name, active_dirty, location) = if self.systems_active {
            let (name, dirty, offset) = binary.as_ref().expect("active systems view");
            (name.clone(), *dirty, format!("File offset {offset:#x}"))
        } else {
            (
                text_name.clone(),
                text_dirty,
                format!(
                    "Ln {}, Col {}    {} cursor(s)",
                    position.line + 1,
                    position.column + 1,
                    self.editor.read(cx).cursor_count()
                ),
            )
        };
        window.set_window_title(&format!(
            "A Less Awful Editor - {}{}",
            active_name,
            if active_dirty { " *" } else { "" }
        ));
        // Keep room for the binary command bar, an expanded Details section,
        // and several data rows when the optional placeholder panel is open.
        let panel_height = if self.panel != Panel::Output {
            (window.viewport_size().height * 0.4).clamp(px(180.0), px(400.0))
        } else if self.systems_active {
            (window.viewport_size().height - px(420.0)).clamp(px(28.0), px(104.0))
        } else {
            px(104.0)
        };
        let tabs = [
            Panel::Terminal,
            Panel::Build,
            Panel::Output,
            Panel::Git,
            Panel::Language,
            Panel::Debug,
            Panel::Extensions,
        ]
        .into_iter()
        .map(|panel| {
            let active = panel == self.panel;
            let label = match panel {
                Panel::Terminal => "Terminal",
                Panel::Output => "Output",
                Panel::Build => "Build",
                Panel::Git => "Git",
                Panel::Language => "Language",
                Panel::Debug => "Debug",
                Panel::Extensions => "Extensions",
            };
            div()
                .id(panel.label())
                .px_3()
                .h_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(rgb(if active { 0xd4dce7 } else { 0x8590a3 }))
                .border_b_1()
                .border_color(rgb(if active { 0x7aa2f7 } else { 0x15191f }))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.panel = panel;
                    this.schedule_session_checkpoint(cx);
                    if panel == Panel::Git {
                        this.git_refresh(cx);
                    }
                    if panel == Panel::Terminal {
                        this.show_terminal(window, cx);
                    }
                    cx.notify();
                }))
        })
        .collect::<Vec<_>>();
        div()
            .capture_key_down(cx.listener(Self::completion_key))
            .on_action(cx.listener(|s, _: &BuildProject, w, cx| {
                s.request_project(project::Action::Build, w, cx)
            }))
            .on_action(cx.listener(|s, _: &NextBuildDiagnostic, w, cx| s.next_diagnostic(w, cx)))
            .on_action(cx.listener(|s, _: &DebugLaunch, w, cx| {
                s.debug_action(ide::DebugAction::Launch, w, cx)
            }))
            .on_action(cx.listener(|s, _: &ToggleBreakpoint, w, cx| {
                s.debug_action(ide::DebugAction::Toggle, w, cx)
            }))
            .on_action(cx.listener(|s, _: &DebugPause, w, cx| {
                s.debug_action(ide::DebugAction::Pause, w, cx)
            }))
            .on_action(
                cx.listener(|s, _: &StepOver, w, cx| s.debug_action(ide::DebugAction::Over, w, cx)),
            )
            .on_action(
                cx.listener(|s, _: &StepInto, w, cx| s.debug_action(ide::DebugAction::Into, w, cx)),
            )
            .on_action(
                cx.listener(|s, _: &StepOut, w, cx| s.debug_action(ide::DebugAction::Out, w, cx)),
            )
            .on_action(
                cx.listener(|s, _: &DebugStop, w, cx| {
                    s.debug_action(ide::DebugAction::Stop, w, cx)
                }),
            )
            .on_action(cx.listener(|s, _: &WatchSelection, w, cx| {
                s.debug_action(ide::DebugAction::Watch, w, cx)
            }))
            .on_action(cx.listener(|s, _: &CompleteWord, w, cx| {
                s.language_request(ide::Feature::Complete, w, cx)
            }))
            .on_action(
                cx.listener(|s, _: &RenameSymbol, w, cx| s.open_bar(commands::Bar::Rename, w, cx)),
            )
            .on_action(cx.listener(|s, _: &DocumentOutline, w, cx| {
                s.language_request(ide::Feature::Outline, w, cx)
            }))
            .on_action(cx.listener(|s, _: &SignatureHelp, w, cx| {
                s.language_request(ide::Feature::Signature, w, cx)
            }))
            .on_action(cx.listener(|s, _: &SymbolImplementation, w, cx| {
                s.language_request(ide::Feature::Implementation, w, cx)
            }))
            .on_action(cx.listener(|s, _: &SymbolDefinition, w, cx| {
                s.language_request(ide::Feature::Definition, w, cx)
            }))
            .on_action(cx.listener(|s, _: &SymbolReferences, w, cx| {
                s.language_request(ide::Feature::References, w, cx)
            }))
            .on_action(cx.listener(|s, _: &SymbolHover, w, cx| {
                s.language_request(ide::Feature::Hover, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FormatDocument, window, cx| {
                    this.format_document(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &CommandPalette, window, cx| this.open_palette(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NewDocument, window, cx| {
                if this.fresh_document(cx) {
                    this.show_editor(window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &QuickOpen, window, cx| this.show_file_picker(window, cx)),
            )
            .on_action(cx.listener(|this, _: &FindWorkspace, window, cx| {
                this.show_workspace_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| {
                this.open_bar(commands::Bar::Find, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| {
                this.open_bar(commands::Bar::Line, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find_match(false, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.find_match(true, cx)))
            .on_action(
                cx.listener(|this, _: &FocusEditor, window, cx| this.show_editor(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FocusTerminal, window, cx| this.show_terminal(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NextDocument, window, cx| {
                this.next_document(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| this.open_menu(0, window, cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.commands.bar.is_some() {
                    this.dismiss_transient(cx);
                    this.focus_active(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.request_open(window, cx)))
            .on_action(
                cx.listener(|this, _: &OpenFolder, window, cx| this.choose_folder(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Save, window, cx| this.save_active(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SaveAs, window, cx| this.save_active(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &InspectBinary, window, cx| this.request_inspect(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowEditor, window, cx| this.show_editor(window, cx)))
            .on_action(cx.listener(|this, _: &ShowAssembly, window, cx| {
                this.show_systems(Lens::Assembly, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowBytes, window, cx| {
                this.show_systems(Lens::Bytes, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowOverview, window, cx| {
                this.show_systems(Lens::Overview, window, cx)
            }))
            .on_action(cx.listener(|this, _: &TogglePanels, _, cx| {
                this.panels_visible = !this.panels_visible;
                this.schedule_session_checkpoint(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close_document(window, cx)))
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                this.request_replace(Intent::Close, window, cx)
            }))
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .font_family("Inter")
            .text_size(px(12.0))
            .bg(rgb(0x101216))
            .text_color(rgb(0xd4dce7))
            .relative()
            .child(self.menu_bar(cx))
            .when_some(self.commands.bar, |root, bar| {
                root.child(self.command_bar(bar))
            })
            .child(
                div()
                    .h(px(30.0))
                    .flex_shrink_0()
                    .flex()
                    .min_w_0()
                    .id("document-tabs")
                    .overflow_x_scroll()
                    .border_b_1()
                    .border_color(rgb(0x2a313c))
                    .bg(rgb(0x15191f))
                    .children(self.document_tabs(cx))
                    .when_some(binary, |bar, (name, dirty, _)| {
                        bar.child(
                            div()
                                .id("binary-document-tab")
                                .h_full()
                                .min_w_0()
                                .max_w(px(240.0))
                                .px_3()
                                .flex()
                                .items_center()
                                .gap_2()
                                .cursor_pointer()
                                .border_b_1()
                                .border_color(rgb(0x2a313c))
                                .text_color(rgb(0x8590a3))
                                .when(self.systems_active, |tab| {
                                    tab.bg(rgb(0x1b2028))
                                        .border_color(rgb(0x7aa2f7))
                                        .text_color(rgb(0xd4dce7))
                                })
                                .child(div().min_w_0().truncate().child(name))
                                .when(dirty, |tab| {
                                    tab.child(
                                        div()
                                            .size(px(5.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(rgb(0x7aa2f7)),
                                    )
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.resume_systems(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(self.quick_open.visible(), |row| {
                        row.child(self.file_picker_view(cx))
                    })
                    .when(
                        self.workspace_search.visible && !self.quick_open.visible(),
                        |row| row.child(self.workspace_search_view(cx)),
                    )
                    .when(
                        self.explorer_visible
                            && !self.workspace_search.visible
                            && !self.quick_open.visible(),
                        |row| row.child(self.explorer_view(cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .when(!self.systems_active, |column| {
                                column.when_some(self.path.as_ref(), |column, path| {
                                    column.child(
                                        div()
                                            .h(px(24.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .px_3()
                                            .bg(rgb(0x101216))
                                            .text_size(px(11.0))
                                            .text_color(rgb(0x8590a3))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(path.display().to_string()),
                                            ),
                                    )
                                })
                            })
                            .child(div().flex_1().min_h_0().child(if self.systems_active {
                                self.workbench
                                    .as_ref()
                                    .expect("active systems view")
                                    .clone()
                                    .into_any_element()
                            } else {
                                self.editor.clone().into_any_element()
                            })),
                    ),
            )
            .child(self.recovery_view(cx))
            .when(self.panels_visible, |root| {
                root.child(
                    div()
                        .h(panel_height)
                        .flex_shrink_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .border_t_1()
                        .border_color(rgb(0x2a313c))
                        .bg(rgb(0x15191f))
                        .child(
                            div()
                                .id("panel-tabs")
                                .h(px(28.0))
                                .flex_shrink_0()
                                .flex()
                                .overflow_x_scroll()
                                .children(tabs),
                        )
                        .child(div().when(self.panel == Panel::Terminal, |v| {
                            v.flex_1()
                                .min_h_0()
                                .when_some(self.terminal.as_ref(), |v, t| v.child(t.clone()))
                                .when(self.terminal.is_none(), |v| {
                                    v.child(
                                        div()
                                            .track_focus(&self.session.terminal_focus)
                                            .key_context("Terminal")
                                            .h_full()
                                            .w_full()
                                            .px_3()
                                            .py_2()
                                            .child(
                                                "Terminal paused. Press Enter or click to start.",
                                            )
                                            .on_key_down(cx.listener(
                                                |this, event: &gpui::KeyDownEvent, window, cx| {
                                                    if event.keystroke.key == "enter" {
                                                        this.show_terminal(window, cx);
                                                    }
                                                },
                                            ))
                                            .on_mouse_down(
                                                gpui::MouseButton::Left,
                                                cx.listener(|this, _, window, cx| {
                                                    this.show_terminal(window, cx)
                                                }),
                                            ),
                                    )
                                })
                        }))
                        .when(self.panel == Panel::Extensions, |v| {
                            v.child(div().flex_1().min_h_0().child(self.extensions_view(cx)))
                        })
                        .when(self.panel == Panel::Debug, |v| {
                            v.child(div().flex_1().min_h_0().child(self.debug_view(cx)))
                        })
                        .when(self.panel == Panel::Language, |v| {
                            v.child(div().flex_1().min_h_0().child(self.language_view(cx)))
                        })
                        .when(self.panel == Panel::Build, |v| {
                            v.child(div().flex_1().min_h_0().child(self.project_view(cx)))
                        })
                        .when(self.panel == Panel::Git, |v| {
                            v.child(div().flex_1().min_h_0().child(self.git_view(cx)))
                        })
                        .when(self.panel == Panel::Output, |view| {
                            view.child(
                                div()
                                    .id("panel-message")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .px_3()
                                    .py_2()
                                    .text_size(px(11.0))
                                    .whitespace_normal()
                                    .text_color(rgb(0x8590a3))
                                    .child(if self.panel == Panel::Output {
                                        self.status.clone()
                                    } else {
                                        self.panel.message().into()
                                    }),
                            )
                        }),
                )
            })
            .child(
                div()
                    .h(px(22.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .border_t_1()
                    .border_color(rgb(0x2a313c))
                    .bg(rgb(0x15191f))
                    .text_color(rgb(0x8590a3))
                    .text_size(px(11.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.status.clone()),
                    )
                    .child(div().max_w(px(220.0)).min_w_0().truncate().child(location)),
            )
            .child(self.completion_popup(window, cx))
            .when(self.commands.palette.visible, |root| {
                root.child(self.palette_popup(cx))
            })
            .when_some(self.commands.menu, |root, index| {
                root.child(self.menu_popup(index, cx))
            })
    }
}

impl AppShell {
    fn explorer_view(&self, cx: &mut Context<Self>) -> Div {
        let rows = self
            .explorer_tree
            .rows()
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let selected = if row.directory {
                    self.explorer_selected.as_ref() == Some(&row.path)
                } else {
                    self.path.as_ref() == Some(&row.path)
                };
                let path = row.path.clone();
                div()
                    .id(("explorer-entry", index))
                    .min_w(px(160.0 + row.depth as f32 * 14.0))
                    .h(px(25.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .pl(px(12.0 + row.depth as f32 * 14.0))
                    .pr_2()
                    .gap_1()
                    .text_size(px(12.0))
                    .bg(rgb(if selected && !row.note {
                        0x233044
                    } else {
                        0x15191f
                    }))
                    .text_color(rgb(if row.note { 0x8590a3 } else { 0xd4dce7 }))
                    .when(!row.note, |view| view.cursor_pointer())
                    .child(
                        div()
                            .w(px(12.0))
                            .flex_shrink_0()
                            .text_color(rgb(0x8590a3))
                            .child(if row.directory {
                                if row.expanded { "▾" } else { "▸" }
                            } else {
                                ""
                            }),
                    )
                    .child(div().min_w_0().truncate().child(row.name))
                    .when(!row.note, |view| {
                        view.on_click(cx.listener(move |this, _, window, cx| {
                            this.explorer_selected = Some(path.clone());
                            if row.directory {
                                if this.explorer_tree.toggle(&path) {
                                    this.load_folder(path.clone(), window, cx);
                                }
                                cx.notify();
                            } else {
                                this.open_text_path(path.clone(), window, cx);
                            }
                        }))
                    })
            })
            .collect::<Vec<_>>();
        div()
            .w(px(240.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(0x2a313c))
            .bg(rgb(0x15191f))
            .child(div().px_3().py_2().text_color(rgb(0xd4dce7)).child("Files"))
            .when(self.explorer_tree.root.is_none(), |view| {
                view.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_color(rgb(0x8590a3))
                        .child("Open a folder to browse your files."),
                )
            })
            .child(
                div()
                    .id("explorer-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardItem, TestAppContext, VisualTestContext};

    #[gpui::test]
    fn direct_text_open_edits_and_saves_without_project_or_tools(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source λ.c");
        std::fs::write(&path, "int answer = 42;\n").unwrap();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let mut shell = AppShell::new(window, cx);
            shell.open_target(OpenTarget::Text(path.clone()), window, cx);
            shell
        });
        cx.run_until_parked();
        assert_eq!(
            contents(&shell, cx),
            (b"int answer = 42;\n".to_vec(), false)
        );
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(shell.path.as_ref(), Some(&path));
            assert!(!shell.busy && !shell.explorer_visible);
            assert!(shell.workbench.is_none() && shell.terminal.is_none());
            assert!(shell.explorer_tree.root.is_none());
        });
        cx.simulate_input("// edited\n");
        cx.dispatch_action(Save);
        cx.run_until_parked();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"// edited\nint answer = 42;\n"
        );
        assert!(!contents(&shell, cx).1);
    }

    #[gpui::test]
    fn direct_binary_open_retains_dirty_text_and_uses_binary_views(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.bin");
        let bytes = b"\xb8\x2a\0\0\0\xc3";
        std::fs::write(&path, bytes).unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("keep my source");
        let before = contents(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_target(OpenTarget::Binary(path.clone()), window, cx)
            })
        });
        cx.run_until_parked();
        for view in 0..3 {
            match view {
                0 => cx.dispatch_action(ShowAssembly),
                1 => cx.dispatch_action(ShowBytes),
                _ => cx.dispatch_action(ShowOverview),
            }
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                assert!(shell.systems_active && !shell.busy);
                assert!(shell.terminal.is_none() && shell.explorer_tree.root.is_none());
                let workbench = shell.workbench.as_ref().unwrap().read(cx);
                assert_eq!(workbench.path, path);
                assert_eq!(workbench.snapshot().0.bytes(), bytes);
                assert!(!workbench.is_dirty());
            });
        }
        cx.dispatch_action(ShowEditor);
        assert_eq!(contents(&shell, cx), before);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[gpui::test]
    fn direct_open_failures_preserve_document_and_success_retains_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let invalid = dir.path().join("invalid.txt");
        let valid = dir.path().join("valid.txt");
        std::fs::write(&invalid, [0xff, 0xfe]).unwrap();
        std::fs::write(&valid, "replacement").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("keep my changes");
        let before = contents(&shell, cx);
        for target in [
            OpenTarget::Text(invalid),
            OpenTarget::Binary(dir.path().join("missing.bin")),
        ] {
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| shell.open_target(target, window, cx))
            });
            cx.run_until_parked();
            assert_eq!(contents(&shell, cx), before);
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                assert!(!shell.busy && shell.workbench.is_none());
                assert!(shell.status.contains("failed:"));
            });
        }
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_target(OpenTarget::Text(valid), window, cx)
            })
        });
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(contents(&shell, cx).0, b"replacement");
        cx.dispatch_action(NextDocument);
        assert_eq!(contents(&shell, cx), before);
    }

    #[gpui::test]
    fn direct_folder_open_only_lists_the_selected_scope(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested/hidden.txt"), "not listed yet").unwrap();
        std::fs::write(dir.path().join("visible.txt"), "visible").unwrap();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let mut shell = AppShell::new(window, cx);
            shell.open_target(OpenTarget::Folder(dir.path().into()), window, cx);
            shell
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(shell.explorer_tree.root.as_deref(), Some(dir.path()));
            assert!(shell.explorer_visible && !shell.busy);
            assert!(shell.terminal.is_none() && shell.workbench.is_none() && shell.path.is_none());
            let names: Vec<_> = shell
                .explorer_tree
                .rows()
                .into_iter()
                .map(|row| row.name)
                .collect();
            assert!(names.contains(&"visible.txt".to_owned()));
            assert!(names.contains(&"nested".to_owned()));
            assert!(!names.contains(&"hidden.txt".to_owned()));
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn direct_open_keeps_symlink_restrictions(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("source.txt"), "original").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("retained");
        let before = contents(&shell, cx);
        for target in [
            OpenTarget::Text(link.join("source.txt")),
            OpenTarget::Binary(link.join("source.txt")),
        ] {
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| shell.open_target(target, window, cx))
            });
            cx.run_until_parked();
            assert_eq!(contents(&shell, cx), before);
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                assert!(shell.status.contains("Symbolic links"), "{}", shell.status);
                assert!(shell.workbench.is_none() && shell.path.is_none());
            });
        }
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_target(OpenTarget::Folder(link), window, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let rows = shell.read(cx).explorer_tree.rows();
            assert!(
                rows.iter()
                    .any(|row| row.note && row.name.contains("Symbolic-link"))
            );
            assert!(!rows.iter().any(|row| row.name == "source.txt"));
        });
        assert_eq!(contents(&shell, cx), before);
        assert_eq!(std::fs::read(real.join("source.txt")).unwrap(), b"original");
    }

    fn contents(shell: &Entity<AppShell>, cx: &mut VisualTestContext) -> (Vec<u8>, bool) {
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.editor.update(cx, |editor, _| {
                    let mut bytes = Vec::new();
                    editor.save_snapshot().write_to(&mut bytes).unwrap();
                    (bytes, editor.is_dirty())
                })
            })
        })
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn folder_selection_and_existing_terminal_keep_explicit_cwd(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first project λ");
        let second = root.path().join("second project λ");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.select_folder(first.clone(), window, cx);
                shell.show_terminal(window, cx);
            })
        });
        cx.run_until_parked();
        let terminal = cx.update(|_, cx| shell.read(cx).terminal.clone().unwrap());
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.select_folder(second.clone(), window, cx);
            })
        });
        cx.update(|_, cx| {
            terminal.update(cx, |terminal, _| {
                terminal.test_send(b"pwd > ../before.txt\r")
            })
        });
        let wait_output = |name: &str| {
            let path = root.path().join(name);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Ok(output) = std::fs::read_to_string(&path)
                    && !output.trim().is_empty()
                {
                    return output.trim().to_owned();
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("shell did not write {}", path.display());
        };
        assert_eq!(wait_output("before.txt"), first.to_str().unwrap());
        cx.update(|_, cx| {
            terminal.update(cx, |terminal, _| {
                terminal.test_restart();
                terminal.test_send(b"pwd > ../after.txt\r");
            })
        });
        assert_eq!(wait_output("after.txt"), second.to_str().unwrap());
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn terminal_focus_does_not_save_or_quit_editor_on_control_keys(cx: &mut TestAppContext) {
        use gpui::KeyBinding;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scratch.txt");
        std::fs::write(&path, b"original\n").unwrap();
        cx.update(|cx| {
            cx.bind_keys([
                KeyBinding::new("ctrl-s", Save, None),
                KeyBinding::new("ctrl-q", Quit, None),
            ]);
            init_terminal_keymap(cx);
        });
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            });
        });
        cx.simulate_input("local edit ");
        let dirty = contents(&shell, cx);
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.show_terminal(window, cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-s ctrl-q a b c");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"original\n");
        assert_eq!(contents(&shell, cx), dirty);
        assert!(!cx.has_pending_prompt());
        // Switching back to the editor must restore the normal Save binding.
        cx.update(|window, cx| {
            shell
                .read(cx)
                .editor
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx)
        });
        cx.simulate_keystrokes("ctrl-s");
        cx.run_until_parked();
        assert_eq!(std::fs::read(path).unwrap(), dirty.0);
        assert!(!contents(&shell, cx).1);
    }

    #[gpui::test]
    fn save_as_cancel_failure_success_and_undo_dirty(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.txt");
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("hello e\u{301}👩‍💻");
        let original = contents(&shell, cx);
        assert!(original.1);
        cx.dispatch_action(SaveAs);
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), original);
        cx.dispatch_action(SaveAs);
        cx.simulate_new_path_selection(|_| Some(dir.path().join("missing/file")));
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), original);
        cx.dispatch_action(SaveAs);
        cx.simulate_new_path_selection(|_| Some(path.clone()));
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), original.0);
        assert!(!contents(&shell, cx).1);
        cx.simulate_input("new");
        assert!(contents(&shell, cx).1);
        // The native simulator delivers each scalar as a separate input edit.
        cx.simulate_keystrokes("ctrl-z ctrl-z ctrl-z");
        assert!(!contents(&shell, cx).1);
        cx.simulate_keystrokes("ctrl-y ctrl-y ctrl-y");
        assert!(contents(&shell, cx).1);
    }

    #[gpui::test]
    fn close_and_replacement_cancel_save_discard(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let incoming = dir.path().join("incoming.txt");
        let outgoing = dir.path().join("outgoing.txt");
        std::fs::write(&incoming, "incoming\r\n").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("keep me");
        for action in [false, true] {
            if action {
                cx.dispatch_action(Quit);
            } else {
                cx.dispatch_action(Close);
            }
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer("Cancel");
            cx.run_until_parked();
            assert_eq!(contents(&shell, cx), (b"keep me".to_vec(), true));
        }
        let replace = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.request_replace(
                        Intent::Open(Box::new(persistence::load(&incoming).unwrap())),
                        window,
                        cx,
                    );
                })
            });
        };
        replace(cx);
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx).0, b"keep me");
        replace(cx);
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), (b"keep me".to_vec(), true));
        cx.update(|_, cx| {
            let state = shell.read(cx);
            assert!(state.pending.is_none());
            assert!(state.binary_pending.is_none());
            assert!(state.close_text_revision.is_none());
            assert!(state.close_binary_revision.is_none());
        });
        replace(cx);
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        cx.simulate_new_path_selection(|_| Some(outgoing.clone()));
        cx.run_until_parked();
        assert_eq!(std::fs::read(outgoing).unwrap(), b"keep me");
        assert_eq!(contents(&shell, cx), (b"incoming\r\n".to_vec(), false));
        cx.simulate_input("discard this");
        replace(cx);
        cx.simulate_prompt_answer("Discard");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), (b"incoming\r\n".to_vec(), false));
    }

    #[gpui::test]
    fn incomplete_source_paste_preserves_mixed_endings_and_undo(cx: &mut TestAppContext) {
        let dir = persistence::fixture();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        for (name, signature) in [
            ("answer.c", "int answer(void) {"),
            ("answer.cpp", "int answer() {"),
            ("answer.rs", "fn answer() -> i32 {"),
        ] {
            let path = dir.path().join(name);
            let original = format!("// before\r\n{signature}\n// after\r\n");
            std::fs::write(&path, &original).unwrap();
            cx.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    s.open_document(persistence::load(&path).unwrap(), Some(2), window, cx)
                })
            });
            cx.run_until_parked();
            cx.write_to_clipboard(ClipboardItem::new_string(
                "    // value\r\n    return 7;\n".into(),
            ));
            cx.simulate_keystrokes("secondary-v");
            let pasted =
                format!("// before\r\n{signature}\n    // value\r\n    return 7;\n// after\r\n");
            assert_eq!(contents(&shell, cx).0, pasted.as_bytes(), "{name}");

            // Formatting must leave a mixed-ending document and its undo history intact.
            cx.dispatch_action(FormatDocument);
            cx.run_until_parked();
            cx.update(|_, cx| {
                let s = shell.read(cx);
                let language = s.editor.read(cx).syntax_language().unwrap();
                let program = ale_host_tools::formatting::program(language);
                if program.is_absolute() && program.is_file() {
                    assert!(s.status.contains("mixed"), "{name}: {}", s.status);
                } else {
                    assert!(s.status.contains("ALE_"), "{name}: {}", s.status);
                }
            });
            assert_eq!(contents(&shell, cx), (pasted.into_bytes(), true), "{name}");
            cx.simulate_keystrokes("secondary-z");
            assert_eq!(
                contents(&shell, cx),
                (original.into_bytes(), false),
                "{name}"
            );
        }
    }

    #[gpui::test]
    fn selection_multiline_clipboard_conflict_cancel_and_overwrite(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.txt");
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("replace me");
        cx.simulate_keystrokes("ctrl-a");
        cx.write_to_clipboard(ClipboardItem::new_string("e\u{301}👩‍💻\r\n東京\nlast".into()));
        cx.simulate_keystrokes("ctrl-v");
        let pasted = contents(&shell, cx).0;
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(contents(&shell, cx).0, b"replace me");
        cx.simulate_keystrokes("ctrl-y");
        assert_eq!(contents(&shell, cx).0, pasted);
        cx.dispatch_action(Save);
        cx.simulate_new_path_selection(|_| Some(path.clone()));
        cx.run_until_parked();
        std::fs::write(&path, "external").unwrap();
        cx.simulate_input("new");
        let current = contents(&shell, cx);
        cx.dispatch_action(Save);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), current);
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        cx.dispatch_action(Save);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Overwrite");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), current.0);
        assert!(!contents(&shell, cx).1);
    }
    #[gpui::test]
    fn saving_before_reopening_same_file_reads_the_new_saved_contents(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("same.txt");
        std::fs::write(&path, "old").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_input("new");
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.request_replace(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), (b"newold".to_vec(), false));
        assert_eq!(std::fs::read(path).unwrap(), b"newold");
    }

    #[gpui::test]
    fn edits_during_save_prevent_pending_close_and_require_another_decision(
        cx: &mut TestAppContext,
    ) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapshot.txt");
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("snapshot");
        // Queue I/O and deliver another native-input event before the executor
        // can complete the save. This deterministically exercises the ordering.
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.pending = Some(Intent::Close);
                shell.busy = true;
                let snapshot = shell.editor.update(cx, |editor, _| editor.save_snapshot());
                shell.write_snapshot(path.clone(), snapshot, None, None, window, cx);
                shell.editor.update(cx, |editor, cx| {
                    editor.replace_text_in_range(None, " newer", window, cx)
                });
            })
        });
        cx.run_until_parked();
        assert_eq!(std::fs::read(path).unwrap(), b"snapshot");
        assert_eq!(contents(&shell, cx), (b"snapshot newer".to_vec(), true));
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(contents(&shell, cx).1);
    }
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn conflict_escape_then_cancel_save_as_preserves_external_file(cx: &mut TestAppContext) {
        cx.update(prompts::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_input("local");
        let dirty = contents(&shell, cx);
        std::fs::write(&path, "external change").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external change");
        assert_eq!(contents(&shell, cx), dirty);
        cx.dispatch_action(SaveAs);
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external change");
        assert_eq!(contents(&shell, cx), dirty);
    }

    #[gpui::test]
    fn save_trace_preserves_conflict_cancel_outcome(cx: &mut TestAppContext) {
        for enabled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("scratch.txt");
            let trace_path = dir.path().join("events.jsonl");
            std::fs::write(&path, "original").unwrap();
            let (shell, cx) = cx.add_window_view(AppShell::new);
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.save_trace = if enabled {
                        SaveTrace::with_path(trace_path.clone(), 4096, 256)
                    } else {
                        SaveTrace::disabled()
                    };
                    shell.apply_intent(
                        Intent::Open(Box::new(persistence::load(&path).unwrap())),
                        window,
                        cx,
                    );
                });
            });
            cx.simulate_input("private-payload");
            let dirty = contents(&shell, cx);
            std::fs::write(&path, "external").unwrap();
            cx.dispatch_action(Save);
            cx.run_until_parked();
            cx.simulate_prompt_answer("Cancel");
            cx.run_until_parked();
            assert_eq!(std::fs::read(&path).unwrap(), b"external");
            assert_eq!(contents(&shell, cx), dirty);
            let trace = cx.update(|_, cx| {
                shell.update(cx, |shell, _| {
                    std::mem::replace(&mut shell.save_trace, SaveTrace::disabled())
                })
            });
            assert!(trace.finish_for_test());
            if enabled {
                let text = std::fs::read_to_string(trace_path).unwrap();
                assert!(!text.contains("private-payload"));
                assert!(!text.contains("scratch.txt"));
                let rows: Vec<serde_json::Value> = text
                    .lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect();
                let kinds: Vec<_> = rows
                    .iter()
                    .filter_map(|row| row["event"]["kind"].as_str())
                    .collect();
                assert_eq!(
                    kinds,
                    [
                        "requested",
                        "snapshot_captured",
                        "write_started",
                        "conflict_observed",
                        "prompt_presented",
                        "response_selected",
                        "cancelled"
                    ]
                );
                assert_eq!(
                    rows[3]["event"]["observation"],
                    rows[5]["event"]["observation"]
                );
                assert_eq!(rows.last().unwrap()["complete"], true);
            } else {
                assert!(!trace_path.exists());
            }
        }
    }

    #[gpui::test]
    fn stale_overwrite_response_cannot_change_new_save(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            });
        });
        cx.simulate_input("local");
        let dirty = contents(&shell, cx);
        std::fs::write(&path, "external").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        let newer = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let id = shell
                    .save_trace
                    .begin(shell.editor.read(cx).content_revision());
                shell.active_save = Some(id);
                id
            })
        });
        cx.simulate_prompt_answer("Overwrite");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        assert_eq!(contents(&shell, cx), dirty);
        cx.update(|_, cx| {
            assert_eq!(shell.read(cx).active_save, Some(newer));
        });
    }

    #[gpui::test]
    fn directory_sync_failure_does_not_complete_pending_close(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
                shell.fail_next_directory_sync = true;
            });
        });
        cx.simulate_input("local");
        let captured = contents(&shell, cx);
        assert!(captured.1);
        cx.dispatch_action(Quit);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), captured.0);
        assert_eq!(contents(&shell, cx), captured);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(shell.status.contains("File replaced"));
            assert!(shell.status.contains("Durability is uncertain"));
            assert!(!shell.busy);
            assert!(shell.pending.is_none());
            assert_eq!(shell.path.as_deref(), Some(path.as_path()));
        });
    }

    #[gpui::test]
    fn explicit_overwrite_is_bound_to_observed_version(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_input("local");
        let dirty = contents(&shell, cx);
        std::fs::write(&path, "external one").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        std::fs::write(&path, "external two").unwrap();
        cx.simulate_prompt_answer("Overwrite");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external two");
        assert_eq!(contents(&shell, cx), dirty);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Overwrite");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), dirty.0);
        assert!(!contents(&shell, cx).1);
    }

    #[gpui::test]
    fn typing_while_conflict_waits_keeps_newer_revision_dirty(cx: &mut TestAppContext) {
        use gpui::EntityInputHandler;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_input("local");
        let saved_snapshot = contents(&shell, cx).0;
        std::fs::write(&path, "external").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.update(|window, cx| {
            let editor = shell.read(cx).editor.clone();
            editor.update(cx, |editor, cx| {
                editor.replace_text_in_range(Some(0..0), "newer", window, cx);
            });
        });
        let newer = contents(&shell, cx);
        assert_ne!(newer.0, saved_snapshot);
        cx.simulate_prompt_answer("Overwrite");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), saved_snapshot);
        assert_eq!(contents(&shell, cx), newer);
        assert!(newer.1);
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn conflict_double_response_does_not_write_twice(cx: &mut TestAppContext) {
        cx.update(prompts::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        let trace_path = dir.path().join("events.jsonl");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.save_trace = SaveTrace::with_path(trace_path.clone(), 4096, 256);
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            });
        });
        cx.simulate_input("local");
        let dirty = contents(&shell, cx);
        std::fs::write(&path, "external").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        // The real prompt closes after Escape; repeat that key instead of
        // inventing a second response to an already dismissed prompt.
        cx.simulate_keystrokes("escape escape");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        assert_eq!(contents(&shell, cx), dirty);
        let trace = cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                std::mem::replace(&mut shell.save_trace, SaveTrace::disabled())
            })
        });
        assert!(trace.finish_for_test());
        let rows: Vec<serde_json::Value> = std::fs::read_to_string(trace_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let kinds: Vec<_> = rows
            .iter()
            .filter_map(|row| row["event"]["kind"].as_str())
            .collect();
        let cancelled = kinds.iter().position(|kind| *kind == "cancelled").unwrap();
        assert!(!kinds[cancelled + 1..].contains(&"write_started"));
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn conflict_prompt_defaults_to_cancel_on_enter(cx: &mut TestAppContext) {
        cx.update(prompts::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_input("local");
        let dirty = contents(&shell, cx);
        std::fs::write(&path, "external one").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        cx.update(|_, cx| assert!(shell.read(cx).busy));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external one");
        assert_eq!(contents(&shell, cx), dirty);
        cx.update(|_, cx| {
            let state = shell.read(cx);
            assert!(!state.busy);
            assert!(state.pending.is_none());
            assert!(state.binary_pending.is_none());
            assert_eq!(state.path.as_deref(), Some(path.as_path()));
        });
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn cancelled_conflict_cannot_authorize_later_save(cx: &mut TestAppContext) {
        cx.update(prompts::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.txt");
        std::fs::write(&path, "original").unwrap();
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_intent(
                    Intent::Open(Box::new(persistence::load(&path).unwrap())),
                    window,
                    cx,
                );
            })
        });
        cx.simulate_input("local");
        let dirty = contents(&shell, cx);
        std::fs::write(&path, "external one").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        std::fs::write(&path, "external two").unwrap();
        cx.dispatch_action(Save);
        cx.run_until_parked();
        cx.update(|_, cx| assert!(shell.read(cx).busy));
        assert_eq!(std::fs::read(&path).unwrap(), b"external two");
        assert_eq!(contents(&shell, cx), dirty);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&path).unwrap(), b"external two");
        assert_eq!(contents(&shell, cx), dirty);
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn linux_confirmation_escape_cancels_and_restores_input_focus(cx: &mut TestAppContext) {
        cx.update(prompts::init);
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("keep");
        cx.dispatch_action(Quit);
        cx.simulate_keystrokes("escape");
        cx.simulate_input("x");
        assert_eq!(contents(&shell, cx), (b"keepx".to_vec(), true));
        cx.dispatch_action(Close);
        // The focused default is Cancel, so Enter must also preserve work.
        cx.simulate_keystrokes("enter");
        cx.simulate_input("y");
        assert_eq!(contents(&shell, cx), (b"keepxy".to_vec(), true));
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[gpui::test]
    fn recovered_c_keeps_existing_text_on_cancel_and_uses_text_lifecycle(cx: &mut TestAppContext) {
        let (_dir, path, image, site) = crate::recompiler::tests::fixture();
        let text_dir = tempfile::tempdir().unwrap();
        let text_path = text_dir.path().join("existing.c");
        let recovered_path = text_dir.path().join("recovered.c");
        let (shell, cx) = cx.add_window_view(AppShell::new);
        cx.simulate_input("named source");
        cx.dispatch_action(SaveAs);
        cx.simulate_new_path_selection(|_| Some(text_path.clone()));
        cx.run_until_parked();
        cx.simulate_input(" local edit");
        let dirty = contents(&shell, cx);
        std::fs::write(&text_path, "external source").unwrap();
        let target = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let workbench = cx.new(|cx| Workbench::new(path, image, cx));
                let target = ReplacementTarget {
                    workbench: workbench.entity_id(),
                    binary_revision: 0,
                    site,
                };
                shell.workbench = Some(workbench);
                target
            })
        });
        let recovered = "int roundtrip(int x){return x+1;}";
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.request_replace(
                    Intent::RecoveredC(recovered.into(), target.clone()),
                    window,
                    cx,
                )
            })
        });
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), dirty);
        assert_eq!(std::fs::read(&text_path).unwrap(), b"external source");
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.request_replace(
                    Intent::RecoveredC(recovered.into(), target.clone()),
                    window,
                    cx,
                )
            })
        });
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx), dirty);
        assert_eq!(std::fs::read(&text_path).unwrap(), b"external source");
        cx.update(|_, cx| {
            let state = shell.read(cx);
            assert!(state.pending.is_none());
            assert!(state.binary_pending.is_none());
            assert!(state.close_text_revision.is_none());
            assert!(state.close_binary_revision.is_none());
            assert!(state.workbench.is_some());
        });
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.request_replace(Intent::RecoveredC(recovered.into(), target), window, cx)
            })
        });
        cx.simulate_prompt_answer("Discard");
        cx.run_until_parked();
        assert_eq!(contents(&shell, cx).0, recovered.as_bytes());
        cx.dispatch_action(SaveAs);
        cx.simulate_new_path_selection(|_| Some(recovered_path.clone()));
        cx.run_until_parked();
        assert_eq!(
            std::fs::read(&recovered_path).unwrap(),
            recovered.as_bytes()
        );
        assert_eq!(std::fs::read(&text_path).unwrap(), b"external source");
        cx.simulate_input(" ");
        cx.dispatch_action(Close);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert!(contents(&shell, cx).1);
    }
}
