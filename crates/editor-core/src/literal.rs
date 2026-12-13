//! Non-overlapping literal matches in a slice, using the same byte offsets
//! as str::match_indices. A UTF-8 query cannot start inside a scalar.
use memchr::memmem::Finder;
use ropey::RopeSlice;

const WINDOW: usize = 32 * 1024;

/// Visit offsets in order, stopping at the first one accepted by the caller.
/// A visitor that always returns false counts or collects all occurrences.
pub(super) fn scan(
    text: RopeSlice<'_>,
    query: &str,
    mut accept: impl FnMut(usize) -> bool,
) -> Option<usize> {
    if query.is_empty() || text.len_bytes() < query.len() {
        return None;
    }
    let finder = Finder::new(query);
    if let Some(contiguous) = text.as_str() {
        return finder.find_iter(contiguous.as_bytes()).find(|&i| accept(i));
    }

    // Amortize the overlap copy even when a query spans many rope chunks.
    let window = WINDOW
        .max(query.len().saturating_mul(2))
        .min(text.len_bytes());
    let mut bytes = Vec::with_capacity(window);
    let mut base = 0;
    for chunk in text.chunks() {
        bytes.extend_from_slice(chunk.as_bytes());
        if bytes.len() < window && base + bytes.len() < text.len_bytes() {
            continue;
        }
        let mut end = 0;
        for i in finder.find_iter(&bytes) {
            if accept(base + i) {
                return Some(base + i);
            }
            end = i + query.len();
        }
        // A partial match can begin at most query.len() - 1 bytes before
        // the next chunk, and never inside a previously reported match.
        let consumed = end.max(bytes.len().saturating_sub(query.len() - 1));
        bytes.drain(..consumed);
        base += consumed;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;

    #[test]
    fn streamed_search_agrees_with_str_for_overlap_unicode_and_long_queries() {
        let source = format!(
            "{}{}{}",
            "a".repeat(WINDOW * 3),
            "λ🙂a\r\n".repeat(WINDOW / 3),
            "a".repeat(WINDOW + 7),
        );
        let rope = Rope::from_str(&source);
        for query in [
            "a".into(),
            "aaa".into(),
            "a".repeat(WINDOW + 1),
            "a".repeat(source.len() + 1),
            "λ🙂a\r\n".repeat(5000),
            "\r\nλ".into(),
            "🙂".into(),
            "not present".into(),
        ] {
            let expected: Vec<_> = source.match_indices(&query).map(|(i, _)| i).collect();
            let mut found = Vec::new();
            assert_eq!(
                scan(rope.slice(..), &query, |i| {
                    found.push(i);
                    false
                }),
                None
            );
            assert_eq!(found, expected);
            let next = scan(rope.slice(..), &query, |i| i > WINDOW);
            assert_eq!(next, expected.into_iter().find(|i| *i > WINDOW));
        }
    }
}
