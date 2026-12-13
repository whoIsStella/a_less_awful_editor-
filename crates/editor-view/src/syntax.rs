//! Incremental parsing is isolated from input and paint. Each document has at
//! most one outstanding job. A newer revision never displays stale captures.
use super::*;
use std::time::{Duration, Instant};
use tree_sitter::{
    InputEdit, Parser, Point as SyntaxPoint, Query, QueryCursor, StreamingIterator, Tree,
};

const MAX_BYTES: usize = 512 * 1024;
const MAX_SPANS: usize = 50_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyntaxLanguage {
    C,
    Cpp,
    Rust,
}

impl SyntaxLanguage {
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "C" | "H" => Some(Self::Cpp),
            _ => match extension.to_ascii_lowercase().as_str() {
                "c" | "h" => Some(Self::C),
                "cc" | "cxx" | "cpp" | "hh" | "hpp" | "hxx" | "ipp" => Some(Self::Cpp),
                "rs" => Some(Self::Rust),
                _ => None,
            },
        }
    }

    fn grammar(self) -> (tree_sitter::Language, String) {
        match self {
            Self::Rust => (
                tree_sitter_rust::LANGUAGE.into(),
                tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            ),
            Self::C => (
                tree_sitter_c::LANGUAGE.into(),
                tree_sitter_c::HIGHLIGHT_QUERY.into(),
            ),
            Self::Cpp => (
                tree_sitter_cpp::LANGUAGE.into(),
                format!(
                    "{}\n{}",
                    tree_sitter_c::HIGHLIGHT_QUERY,
                    tree_sitter_cpp::HIGHLIGHT_QUERY
                ),
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Syntax {
    pub(super) language: Option<SyntaxLanguage>,
    revision: Option<u64>,
    busy: bool,
    generation: u64,
    parsed: Option<Parsed>,
}

struct Parsed {
    source: String,
    tree: Tree,
    query: Query,
    spans: Vec<(Range<usize>, u32)>,
}

fn point(text: &str) -> SyntaxPoint {
    SyntaxPoint::new(
        text.bytes().filter(|b| *b == b'\n').count(),
        text.rsplit('\n').next().unwrap().len(),
    )
}

// A single encompassing change also covers undo, paste and IME commits.
// Tree-sitter columns count UTF-8 bytes, even when the editor counts scalars.
fn difference(old: &str, new: &str) -> InputEdit {
    let prefix = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    let suffix = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    InputEdit {
        start_byte: prefix,
        old_end_byte: old.len() - suffix,
        new_end_byte: new.len() - suffix,
        start_position: point(&old[..prefix]),
        old_end_position: point(&old[..old.len() - suffix]),
        new_end_position: point(&new[..new.len() - suffix]),
    }
}

fn color(capture: &str) -> Option<u32> {
    Some(match capture.split('.').next()? {
        "keyword" => 0xbb9af7,
        "function" | "constructor" => 0x7aa2f7,
        "type" => 0x7dcfff,
        "string" | "character" => 0x9ece6a,
        "constant" | "number" | "boolean" => 0xff9e64,
        "comment" => 0x8594ac,
        "attribute" | "label" => 0xe0af68,
        _ => return None,
    })
}

fn parse(language: SyntaxLanguage, source: String, previous: Option<Parsed>) -> Option<Parsed> {
    let (grammar, patterns) = language.grammar();
    let mut parser = Parser::new();
    parser.set_language(&grammar).ok()?;
    let (old, query) = if let Some(mut old) = previous {
        old.tree.edit(&difference(&old.source, &source));
        (Some(old.tree), old.query)
    } else {
        (None, Query::new(&grammar, &patterns).ok()?)
    };
    let start = Instant::now();
    let limit = Duration::from_secs(1);
    let mut expired = |_: &tree_sitter::ParseState| start.elapsed() > limit;
    let tree = parser.parse_with_options(
        &mut |offset, _| source.as_bytes().get(offset..).unwrap_or_default(),
        old.as_ref(),
        Some(tree_sitter::ParseOptions::new().progress_callback(&mut expired)),
    )?;
    let mut cursor = QueryCursor::new();
    let mut spans = Vec::new();
    {
        let mut captures = cursor.captures(&query, tree.root_node(), source.as_bytes());
        let mut byte = 0;
        let mut scalar = 0;
        while let Some((matched, index)) = captures.next() {
            if spans.len() >= MAX_SPANS || start.elapsed() > limit {
                return None;
            }
            let capture = matched.captures[*index];
            let Some(rgb) = color(query.capture_names()[capture.index as usize]) else {
                continue;
            };
            let range = capture.node.byte_range();
            if range.start < byte || range.is_empty() {
                continue;
            }
            scalar += source.get(byte..range.start)?.chars().count();
            let end = scalar + source.get(range.clone())?.chars().count();
            spans.push((scalar..end, rgb));
            byte = range.end;
            scalar = end;
        }
    }
    Some(Parsed {
        source,
        tree,
        query,
        spans,
    })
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

    #[test]
    fn incremental_capture_ranges_match_clean_parse_for_all_grammars() {
        for (extension, code) in [
            ("rs", "fn main() { let x = \"λ\"; }"),
            ("c", "int main(void) { return 42; }"),
            ("cpp", "class Example { public: int f() {return 1;} };"),
        ] {
            let language = SyntaxLanguage::from_extension(extension).unwrap();
            let before = parse(
                language,
                "/* α */\r\n\t".to_owned() + &code[..code.len() / 2],
                None,
            )
            .unwrap();
            let source = format!("/* α🙂\ncomment */\r\n\t{code}");
            let updated = parse(language, source.clone(), Some(before)).unwrap();
            let clean = parse(language, source.clone(), None).unwrap();
            assert_eq!(updated.spans, clean.spans);
            assert!(updated.spans.len() >= 3, "{extension}");
            let (range, style) = &updated.spans[0];
            assert_eq!(
                source.chars().take(range.end).collect::<String>(),
                "/* α🙂\ncomment */"
            );
            assert_eq!(Some(*style), color("comment"));
        }
    }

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
            assert_eq!(parsed.source, view.text());
            assert_eq!(view.syntax.revision, Some(0));
            assert_eq!(view.rows.len(), 2);
        });
    }
}
