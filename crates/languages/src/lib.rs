//! Portable document grammars and incremental highlighting. Offsets are Unicode scalars.
pub mod extensions;
pub mod transform;
use std::ops::Range;
use std::time::{Duration, Instant};
use tree_sitter::{
    InputEdit, Parser, Point as SyntaxPoint, Query, QueryCursor, StreamingIterator, Tree,
};

pub const MAX_BYTES: usize = 512 * 1024;
const MAX_SPANS: usize = 50_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyntaxLanguage {
    C,
    Cpp,
    Rust,
    Python,
    JavaScript,
    Jsx,
    TypeScript,
    Tsx,
    Go,
    Json,
}

impl SyntaxLanguage {
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "C" | "H" => Some(Self::Cpp),
            _ => match extension.to_ascii_lowercase().as_str() {
                "c" | "h" => Some(Self::C),
                "cc" | "cxx" | "cpp" | "hh" | "hpp" | "hxx" | "ipp" => Some(Self::Cpp),
                "rs" => Some(Self::Rust),
                "py" | "pyw" | "pyi" => Some(Self::Python),
                "js" | "mjs" | "cjs" => Some(Self::JavaScript),
                "jsx" => Some(Self::Jsx),
                "ts" | "mts" | "cts" => Some(Self::TypeScript),
                "tsx" => Some(Self::Tsx),
                "go" => Some(Self::Go),
                "json" => Some(Self::Json),
                _ => None,
            },
        }
    }

    pub const ALL: [Self; 10] = [
        Self::C,
        Self::Cpp,
        Self::Rust,
        Self::Python,
        Self::JavaScript,
        Self::Jsx,
        Self::TypeScript,
        Self::Tsx,
        Self::Go,
        Self::Json,
    ];

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|lang| lang.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Rust => "rust",
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::Jsx => "javascriptreact",
            Self::TypeScript => "typescript",
            Self::Tsx => "typescriptreact",
            Self::Go => "go",
            Self::Json => "json",
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE,
            Self::C => tree_sitter_c::LANGUAGE,
            Self::Cpp => tree_sitter_cpp::LANGUAGE,
            Self::Python => tree_sitter_python::LANGUAGE,
            Self::JavaScript | Self::Jsx => tree_sitter_javascript::LANGUAGE,
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
            Self::Go => tree_sitter_go::LANGUAGE,
            Self::Json => tree_sitter_json::LANGUAGE,
        }
        .into()
    }

    fn patterns(self) -> String {
        use tree_sitter_javascript::{HIGHLIGHT_QUERY as JS, JSX_HIGHLIGHT_QUERY as JSX};
        use tree_sitter_typescript::HIGHLIGHTS_QUERY as TS;
        match self {
            Self::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
            Self::C => tree_sitter_c::HIGHLIGHT_QUERY.into(),
            Self::Cpp => format!(
                "{}\n{}",
                tree_sitter_c::HIGHLIGHT_QUERY,
                tree_sitter_cpp::HIGHLIGHT_QUERY
            ),
            Self::Python => tree_sitter_python::HIGHLIGHTS_QUERY.into(),
            Self::JavaScript | Self::Jsx => format!("{JS}\n{JSX}"),
            Self::TypeScript => format!("{TS}\n{JS}"),
            Self::Tsx => format!("{TS}\n{JS}\n{JSX}"),
            Self::Go => tree_sitter_go::HIGHLIGHTS_QUERY.into(),
            Self::Json => tree_sitter_json::HIGHLIGHTS_QUERY.into(),
        }
    }
}

pub struct Parsed {
    language: SyntaxLanguage,
    source: String,
    tree: Tree,
    query: Query,
    pub spans: Vec<(Range<usize>, u32)>,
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
        "attribute" | "label" | "tag" | "property" => 0xe0af68,
        _ => return None,
    })
}

impl Parsed {
    pub fn source(&self) -> &str {
        &self.source
    }
}

pub fn parse(language: SyntaxLanguage, source: String, previous: Option<Parsed>) -> Option<Parsed> {
    if source.len() > MAX_BYTES {
        return None;
    }
    let previous = previous.filter(|old| old.language == language);
    let grammar = language.grammar();
    let mut parser = Parser::new();
    parser.set_language(&grammar).ok()?;
    let (old, query) = if let Some(mut old) = previous {
        old.tree.edit(&difference(&old.source, &source));
        (Some(old.tree), old.query)
    } else {
        (None, Query::new(&grammar, &language.patterns()).ok()?)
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
        language,
        source,
        tree,
        query,
        spans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn web_python_go_and_data_are_incremental() {
        for (ext, code) in [
            ("py", "def answer(x):\n    return x + 42"),
            ("go", "package main\nfunc answer() int { return 42 }"),
            ("js", "function answer(x) { return x + 42; }"),
            ("jsx", "const Title = () => <h1 title='ok'>{42}</h1>;"),
            (
                "ts",
                "function answer(x: number): number { return x + 42; }",
            ),
            ("tsx", "const Title = (x: number) => <h1>{x + 42}</h1>;"),
            ("json", r#"{"answer":42,"label":"λ"}"#),
        ] {
            let language = SyntaxLanguage::from_extension(ext).unwrap();
            let before = parse(language, code.to_string(), None)
                .unwrap_or_else(|| panic!("grammar or query failed for {ext}"));
            assert!(!before.tree.root_node().has_error(), "{ext}");
            let text = code.replace("42", "1234");
            let after = parse(language, text.clone(), Some(before)).unwrap();
            assert!(after.spans.len() >= 2, "{ext} {:?}", after.spans);
            assert_eq!(after.spans, parse(language, text, None).unwrap().spans);
            assert_eq!(SyntaxLanguage::from_id(language.id()), Some(language));
        }
    }
}
