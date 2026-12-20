mod cli;
#[cfg(unix)]
mod reuse;

use ale_ui::{
    AppShell, BuildProject, Close, CommandPalette, CompleteWord, DebugLaunch, DebugPause,
    DebugStop, DocumentOutline, Find, FindNext, FindPrevious, FindWorkspace, FocusEditor,
    FocusTerminal, FormatDocument, GoToLine, InspectBinary, NewDocument, NextBuildDiagnostic,
    NextDocument, Open, OpenFolder, OpenMenu, QuickOpen, Quit, RenameSymbol, Save, SaveAs,
    ShowAssembly, ShowBytes, ShowEditor, ShowOverview, SignatureHelp, StepInto, StepOut, StepOver,
    SymbolDefinition, SymbolHover, SymbolImplementation, SymbolReferences, ToggleBreakpoint,
    TogglePanels,
};
use gpui::{
    App, AppContext, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};

fn shortcut(cx: &App, keys: &str, action: impl gpui::Action) -> KeyBinding {
    KeyBinding::load(keys, Box::new(action), None, false, None, cx)
        .expect("built-in keyboard shortcut")
}

fn main() {
    let mut args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let reuse_window = args.first().is_some_and(|arg| arg == "--reuse-window");
    if reuse_window {
        args.remove(0);
    }
    let target = match cli::parse(args) {
        Ok(cli::Launch::Help) => {
            print!("{}", cli::HELP);
            return;
        }
        Ok(cli::Launch::Empty) => None,
        Ok(cli::Launch::Open(target)) => Some(cli::Launch::Open(target)),
        Ok(cli::Launch::OpenText {
            paths,
            line,
            column,
        }) => Some(cli::Launch::OpenText {
            paths,
            line,
            column,
        }),
        Err(error) => {
            eprintln!("a-less-awful-editor: {error}");
            std::process::exit(2);
        }
    };
    #[cfg(unix)]
    if reuse_window {
        let request = match target {
            Some(cli::Launch::Open(ale_ui::OpenTarget::Text(path))) => Some((vec![path], 1, 1)),
            Some(cli::Launch::OpenText {
                paths,
                line,
                column,
            }) => Some((paths, line, column)),
            _ => None,
        };
        let result = request
            .ok_or_else(|| "--reuse-window requires text paths.".to_string())
            .and_then(|(paths, line, column)| reuse::send(paths, line, column));
        if let Err(error) = result {
            eprintln!("a-less-awful-editor: {error}");
            std::process::exit(2);
        }
        return;
    }
    #[cfg(not(unix))]
    if reuse_window {
        eprintln!("a-less-awful-editor: --reuse-window is unavailable on this platform.");
        std::process::exit(2);
    }
    #[cfg(unix)]
    let server = reuse::start().ok();
    gpui_platform::application().run(move |cx: &mut App| {
        #[cfg(unix)]
        let (server_guard, requests) = match server {
            Some((guard, requests)) => (Some(guard), Some(requests)),
            None => (None, None),
        };
        ale_ui::prompts::init(cx);
        cx.bind_keys([
            shortcut(cx, "secondary-shift-p", CommandPalette),
            KeyBinding::new("alt-shift-f", FormatDocument, None),
            shortcut(cx, "secondary-space", CompleteWord),
            shortcut(cx, "secondary-alt-o", DocumentOutline),
            KeyBinding::new("f2", RenameSymbol, None),
            shortcut(cx, "secondary-shift-space", SignatureHelp),
            shortcut(cx, "secondary-f12", SymbolImplementation),
            KeyBinding::new("f12", SymbolDefinition, None),
            KeyBinding::new("shift-f12", SymbolReferences, None),
            shortcut(cx, "secondary-shift-h", SymbolHover),
            KeyBinding::new("f5", DebugLaunch, None),
            KeyBinding::new("f9", ToggleBreakpoint, None),
            KeyBinding::new("f7", DebugPause, None),
            KeyBinding::new("f6", StepOver, None),
            KeyBinding::new("f11", StepInto, None),
            KeyBinding::new("shift-f11", StepOut, None),
            KeyBinding::new("shift-f5", DebugStop, None),
            KeyBinding::new("f1", CommandPalette, None),
            shortcut(cx, "secondary-p", QuickOpen),
            shortcut(cx, "secondary-n", NewDocument),
            shortcut(cx, "secondary-f", Find),
            shortcut(cx, "secondary-shift-f", FindWorkspace),
            shortcut(cx, "secondary-g", GoToLine),
            KeyBinding::new("f3", FindNext, None),
            KeyBinding::new("shift-f3", FindPrevious, None),
            shortcut(cx, "secondary-alt-e", FocusEditor),
            shortcut(cx, "secondary-alt-t", FocusTerminal),
            shortcut(cx, "secondary-tab", NextDocument),
            KeyBinding::new("f10", OpenMenu, None),
            shortcut(cx, "secondary-o", Open),
            shortcut(cx, "secondary-shift-o", InspectBinary),
            shortcut(cx, "secondary-1", ShowEditor),
            shortcut(cx, "secondary-2", ShowOverview),
            shortcut(cx, "secondary-3", ShowAssembly),
            shortcut(cx, "secondary-4", ShowBytes),
            shortcut(cx, "secondary-b", TogglePanels),
            shortcut(cx, "secondary-shift-b", BuildProject),
            KeyBinding::new("f8", NextBuildDiagnostic, None),
            shortcut(cx, "secondary-s", Save),
            shortcut(cx, "secondary-shift-s", SaveAs),
            shortcut(cx, "secondary-w", Close),
            shortcut(cx, "secondary-q", Quit),
        ]);
        ale_ui::init_terminal_keymap(cx);
        cx.set_menus(vec![Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New File", NewDocument),
                MenuItem::action("Open", Open),
                MenuItem::action("Quick Open", QuickOpen),
                MenuItem::action("Open Folder", OpenFolder),
                MenuItem::action("Inspect binary", InspectBinary),
                MenuItem::action("Save", Save),
                MenuItem::action("Save As", SaveAs),
                MenuItem::action("Close", Close),
                MenuItem::action("Quit", Quit),
            ],
        }]);
        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("A Less Awful Editor - Untitled".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let mut shell = AppShell::new(window, cx);
                    #[cfg(unix)]
                    if let (Some(guard), Some(requests)) = (server_guard, requests) {
                        shell.accept_open_requests(requests, Box::new(guard), window, cx);
                    }
                    match target {
                        Some(cli::Launch::Open(target)) => shell.open_target(target, window, cx),
                        Some(cli::Launch::OpenText {
                            paths,
                            line,
                            column,
                        }) => shell.open_text_targets(paths, line, column, window, cx),
                        _ => {}
                    }
                    shell
                })
            },
        );
        cx.spawn(async move |cx| match opening.await {
            Ok(_) => cx.update(|cx| cx.activate(true)),
            Err(error) => {
                eprintln!("a-less-awful-editor: failed to open the editor window: {error}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
