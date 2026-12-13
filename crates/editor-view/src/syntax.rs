//! Incremental parsing is isolated from input and paint. Each document has at
//! most one outstanding job. A newer revision never displays stale captures.
use super::*;
pub use ale_languages::SyntaxLanguage;
use ale_languages::{MAX_BYTES, Parsed, parse};

#[derive(Default)]
pub(super) struct Syntax {
    pub(super) language: Option<SyntaxLanguage>,
    revision: Option<u64>,
    busy: bool,
    generation: u64,
    parsed: Option<Parsed>,
}

impl EditorView {
    pub fn set_syntax(&mut self, language: Option<SyntaxLanguage>) {
        if language != self.syntax.language {
            self.syntax.language = language;
            self.reset_syntax();
        }
    }
    pub(super) fn reset_syntax(&mut self) {
        self.syntax.generation = self.syntax.generation.wrapping_add(1);
        self.syntax.revision = None;
        self.syntax.parsed = None;
    }

    pub(super) fn refresh_syntax(&mut self, cx: &mut Context<Self>) {
        let Some(language) = self.syntax.language else {
            return;
        };
        let revision = self.content_revision();
        if self.syntax.busy || self.syntax.revision == Some(revision) {
            return;
        }
        if self.buffer.len_bytes() > MAX_BYTES {
            self.syntax.revision = Some(revision);
            self.syntax.parsed = None;
            return;
        }
        self.syntax.busy = true;
        let generation = self.syntax.generation;
        let snapshot = self.snapshot();
        let previous = self.syntax.parsed.take();
        cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_executor()
                .spawn(async move {
                    let mut bytes = Vec::new();
                    snapshot.write_to(&mut bytes).ok()?;
                    parse(language, String::from_utf8(bytes).ok()?, previous)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.syntax.busy = false;
                if generation == view.syntax.generation {
                    view.syntax.revision = Some(revision);
                    view.syntax.parsed = parsed;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn syntax_runs(
        &self,
        line: usize,
        offsets: &[usize],
        base: TextRun,
    ) -> Vec<TextRun> {
        let Some(parsed) = &self.syntax.parsed else {
            return vec![base];
        };
        if self.syntax.revision != Some(self.content_revision()) {
            return vec![base];
        }
        let start = self.buffer.line_start(line);
        let end = start + offsets.len() - 1;
        let first = parsed.spans.partition_point(|(r, _)| r.end <= start);
        let mut runs = Vec::new();
        let mut byte = 0;
        for (range, color) in &parsed.spans[first..] {
            if range.start >= end {
                break;
            }
            let left = offsets[range.start.saturating_sub(start)];
            let right = offsets[range.end.min(end) - start];
            if left > byte {
                runs.push(TextRun {
                    len: left - byte,
                    ..base.clone()
                });
            }
            if right > left {
                runs.push(TextRun {
                    len: right - left,
                    color: rgb(*color).into(),
                    ..base.clone()
                });
            }
            byte = right;
        }
        if byte < base.len || runs.is_empty() {
            runs.push(TextRun {
                len: base.len - byte,
                ..base
            });
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn replacing_a_buffer_invalidates_even_identical_revision_numbers(cx: &mut TestAppContext) {
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let mut view = EditorView::new("fn old() {}", cx);
            view.set_syntax(Some(SyntaxLanguage::Rust));
            view
        });
        cx.update(|_, cx| {
            editor.update(cx, |view, cx| {
                view.load(EditorBuffer::with_text("\t/* λ\n\t🙂 */ int x;"), cx);
                view.set_syntax(Some(SyntaxLanguage::C));
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let view = editor.read(cx);
            let parsed = view.syntax.parsed.as_ref().unwrap();
            assert_eq!(parsed.source(), view.text());
            assert_eq!(view.syntax.revision, Some(0));
            assert_eq!(view.rows.len(), 2);
        });
    }
}
