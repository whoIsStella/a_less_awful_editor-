use super::*;
mod git;

#[derive(Default)]
pub(crate) struct Ide {
    git: git::Git,
}
fn pane() -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .px_2()
        .gap_1()
        .text_size(px(12.))
        .text_color(rgb(0xc8d0df))
}
fn bar() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .gap_1()
        .items_center()
        .h(px(28.))
        .overflow_hidden()
}
fn button(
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
