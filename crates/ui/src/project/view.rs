use super::*;
use crate::ide::{bar, button, pane};

pub(super) const PAGE: usize = 64;

fn log_page(text: &str, page: usize) -> (&str, bool) {
    // Partition by bytes so even one enormous tool output line stays bounded.
    const SIZE: usize = 16 * 1024;
    let start = text.floor_char_boundary(page * SIZE);
    let end = text.floor_char_boundary((page + 1) * SIZE);
    (&text[start..end], end < text.len())
}

impl AppShell {
    pub(crate) fn project_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.project;
        let running = state.job.is_some();
        let mut controls = bar().id("project-controls").overflow_x_scroll();
        if running {
            controls = controls.child(
                button("project-stop", "Cancel")
                    .text_color(rgb(0xffad92))
                    .on_click(cx.listener(|s, _, _, cx| s.cancel_project(cx))),
            );
        } else {
            controls =
                controls
                    .child(button("project-build", "Build").on_click(
                        cx.listener(|s, _, w, cx| s.request_project(Action::Build, w, cx)),
                    ))
                    .child(button("project-all", "Test all").on_click(
                        cx.listener(|s, _, w, cx| s.request_project(Action::TestAll, w, cx)),
                    ));
        }
        let dirty = self.editor.read(cx).is_dirty()
            || self.documents.iter().any(|d| d.editor.read(cx).is_dirty());
        let color = if running {
            0x7aa2f7
        } else if state.last.as_ref().is_some_and(|r| r.success) {
            0x9ece6a
        } else {
            0xffc68a
        };
        controls = controls
            .child(
                div()
                    .whitespace_nowrap()
                    .px_2()
                    .text_color(rgb(color))
                    .child(state.message.clone()),
            )
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(rgb(if dirty { 0xe0af68 } else { 0x8a96a8 }))
                    .child(if dirty {
                        "Unsaved edits excluded • Save to include"
                    } else {
                        "Saved files only"
                    }),
            );
        let mut body = pane().child(controls);
        let Some(report) = state.last.as_ref() else {
            let hint = if let Some(root) = &self.explorer_tree.root {
                format!(
                    "{}\ncmake -S . -B build  →  cmake --build build --config Debug\nTest all runs CTest. Build first to choose a single test.",
                    root.display()
                )
            } else {
                "Open a folder containing CMakeLists.txt to build and run its tests.".to_string()
            };
            return body.child(
                div()
                    .whitespace_normal()
                    .text_color(rgb(0x9faec3))
                    .child(hint),
            );
        };
        let page = state.page;
        let first = page * PAGE;
        let mut rows = div()
            .id(("project-results", page))
            .flex_1()
            .min_h_0()
            .overflow_scroll();
        let more = match state.tab {
            Tab::Diagnostics => {
                for (i, d) in report.diagnostics.iter().enumerate().skip(first).take(PAGE) {
                    let path = self
                        .explorer_tree
                        .root
                        .as_deref()
                        .and_then(|root| d.path.strip_prefix(root).ok())
                        .unwrap_or(&d.path);
                    let text =
                        format!("{}:{}:{}   {}", path.display(), d.line, d.column, d.message);
                    rows = rows.child(
                        button(("compiler-message", i), text)
                            .mb_1()
                            .whitespace_normal()
                            .text_color(rgb(if d.message.contains("error") {
                                0xffad99
                            } else {
                                0xe0c689
                            }))
                            .on_click(cx.listener(move |s, _, w, cx| s.open_diagnostic(i, w, cx))),
                    );
                }
                if report.diagnostics.is_empty() {
                    rows = rows.child("No linked diagnostics. See Output for command details.");
                }
                report.diagnostics.len() > first + PAGE
            }
            Tab::Tests => {
                for (i, test) in report.tests.iter().enumerate().skip(first).take(PAGE) {
                    let name = test.clone();
                    let failed = report.failed.contains(test);
                    let prefix = if failed { "Failed  ·  Rerun" } else { "Run" };
                    rows = rows.child(
                        button(("project-run", i), format!("{prefix}   {name}"))
                            .mb_1()
                            .text_color(rgb(if failed { 0xffa78f } else { 0xb7d6ff }))
                            .whitespace_nowrap()
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.request_project(Action::Test(name.clone()), w, cx)
                            })),
                    );
                }
                if report.tests.is_empty() {
                    rows = rows.child("No tests discovered. Check the build output.");
                }
                report.tests.len() > first + PAGE
            }
            Tab::Output | Tab::Failure => {
                let entry = if state.tab == Tab::Failure {
                    state.failure.as_ref().unwrap_or(report)
                } else {
                    report
                };
                let (chunk, more) = log_page(&entry.log, page);
                rows = rows.child(div().whitespace_normal().child(chunk.to_owned()));
                more
            }
        };
        let mut tabs = bar().id("project-pages").overflow_x_scroll();
        for (i, (tab, label)) in [
            (Tab::Output, "Output".to_string()),
            (
                Tab::Diagnostics,
                format!("Diagnostics {}", report.diagnostics.len()),
            ),
            (Tab::Tests, format!("Tests {}", report.tests.len())),
            (Tab::Failure, "Last failure".to_string()),
        ]
        .into_iter()
        .enumerate()
        {
            if tab == Tab::Failure && state.failure.is_none() {
                continue;
            }
            tabs = tabs.child(
                button(("project-tab", i), label)
                    .when(state.tab == tab, |b| {
                        b.bg(rgb(0x324663)).text_color(rgb(0xa9ccff))
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.project.select(tab);
                        cx.notify();
                    })),
            );
        }
        if page > 0 {
            tabs = tabs.child(button("project-prev", "Previous").on_click(cx.listener(
                |s, _, _, cx| {
                    s.project.page = s.project.page.saturating_sub(1);
                    cx.notify();
                },
            )));
        }
        if more {
            tabs = tabs.child(button("project-next", "Next").on_click(cx.listener(
                |s, _, _, cx| {
                    s.project.page += 1;
                    cx.notify();
                },
            )));
        }
        body = body.child(tabs);
        body.child(rows)
    }
}
