mod extensions;
pub(crate) use extensions::Extensions;
mod debug;
use super::*;
mod git;

#[derive(Default)]
pub(crate) struct Ide {
    git: git::Git,
    debugger: debug::Debugger,
    language: lsp::Language,
    polling: bool,
}
pub(super) fn pane() -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .px_2()
        .gap_1()
        .text_size(px(12.))
        .text_color(rgb(0xc8d0df))
}
pub(super) fn bar() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .gap_1()
        .items_center()
        .h(px(28.))
        .overflow_hidden()
}
pub(super) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .cursor_pointer()
        .rounded_sm()
        .bg(rgb(0x222b39))
        .hover(|s| s.bg(rgb(0x324663)))
        .child(label.into())
}
mod lsp;
mod peer;
mod rename;
pub(crate) use debug::DebugAction;
pub(crate) use lsp::Feature;
pub(crate) use rename::Rename;

impl Ide {
    pub(crate) fn reset_folder(&mut self) {
        *self = Self {
            polling: self.polling,
            ..Default::default()
        };
    }
}

impl AppShell {
    pub(crate) fn watch_tool_exit(cx: &mut Context<Self>) {
        cx.on_app_quit(|s, cx| {
            s.project.stop();
            let language = s.ide.language.shutdown();
            let debug = s.ide.debugger.shutdown();
            let a = cx.background_executor().spawn(async move { language() });
            let b = cx.background_executor().spawn(async move { debug() });
            async move {
                a.await;
                b.await;
            }
        })
        .detach();
    }
    fn start_polling(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ide.polling {
            return;
        }
        self.ide.polling = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(60))
                    .await;
                let running = this.update_in(cx, |s, w, cx| {
                    let changed = s.poll_language(w, cx).unwrap_or_else(|e| {
                        s.ide
                            .language
                            .stop(format!("{e} Check the server installation and restart."));
                        true
                    });
                    if let Some(rename) = s.take_rename() {
                        s.preview_symbol_rename(rename, cx);
                    }
                    if s.ide.debugger.poll() || changed {
                        cx.notify();
                    }
                    s.ide.polling = s.ide.language.running() || s.ide.debugger.active();
                    s.ide.polling
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }
}
