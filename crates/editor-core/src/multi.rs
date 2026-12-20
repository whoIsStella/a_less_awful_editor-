//! Multi-selection edits use scalar coordinates in the original snapshot.
//! The last added selection stays primary (native input and caret reveal).
use super::{EditorBuffer, Movement, Selection};

const MAX_CURSORS: usize = 512;
const MAX_INSERT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
pub enum AddCursor {
    Above,
    Below,
    NextMatch,
    Clear,
}

impl EditorBuffer {
    pub fn selections(&self) -> impl Iterator<Item = Selection> + '_ {
        self.secondary
            .iter()
            .copied()
            .chain(std::iter::once(self.selection))
    }

    pub fn has_multiple(&self) -> bool {
        !self.secondary.is_empty()
    }

    pub fn toggle_cursor(&mut self, offset: usize) {
        let offset = self.snap_boundary(offset);
        let hits = |s: &Selection| {
            let range = s.range();
            range.start <= offset && offset <= range.end
        };
        if hits(&self.selection) {
            if let Some(previous) = self.secondary.pop() {
                self.selection = previous;
            }
        } else if let Some(index) = self.secondary.iter().position(hits) {
            self.secondary.remove(index);
        } else if self.secondary.len() + 1 < MAX_CURSORS {
            self.secondary.push(self.selection);
            self.selection = Selection {
                anchor: offset,
                head: offset,
            };
        }
        self.preferred_column = None;
    }

    pub fn add_cursor(&mut self, action: AddCursor) {
        if matches!(action, AddCursor::Clear) {
            self.secondary.clear();
            return;
        }
        if self.secondary.len() + 1 >= MAX_CURSORS {
            return;
        }
        let cursor = self.cursor();
        let next = match action {
            AddCursor::Above | AddCursor::Below => {
                let line = if matches!(action, AddCursor::Above) {
                    let Some(line) = cursor.line.checked_sub(1) else {
                        return;
                    };
                    line
                } else {
                    cursor.line + 1
                };
                let Some(content) = self.line_content(line) else {
                    return;
                };
                let column = self.preferred_column.unwrap_or(cursor.column);
                self.preferred_column = Some(column);
                let offset =
                    self.snap_boundary(self.line_start(line) + column.min(content.chars().count()));
                Selection {
                    anchor: offset,
                    head: offset,
                }
            }
            AddCursor::NextMatch => {
                let range = self.selection.range();
                if range.is_empty() {
                    let word = |c: char| c.is_alphanumeric() || c == '_';
                    let mut left = range.start;
                    let mut right = range.end;
                    while left > 0 && word(self.text.char(left - 1)) {
                        left -= 1;
                    }
                    while right < self.len_chars() && word(self.text.char(right)) {
                        right += 1;
                    }
                    if left != right && !self.has_multiple() {
                        self.set_selection(left, right);
                    }
                    return;
                }
                let query = self.selected_text();
                let mut taken = self.selections().map(|s| s.range()).collect::<Vec<_>>();
                taken.sort_by_key(|r| r.start);
                let find = |part: std::ops::Range<usize>| {
                    let slice = self.text.slice(part.clone());
                    let offset = |byte| part.start + slice.byte_to_char(byte);
                    super::literal::scan(slice, &query, |byte| {
                        let start = offset(byte);
                        let i = taken.partition_point(|r| r.end <= start);
                        taken.get(i).is_none_or(|r| r.start >= start + range.len())
                    })
                    .map(offset)
                };
                let Some(offset) = find(range.end..self.len_chars()).or_else(|| find(0..range.end))
                else {
                    return;
                };
                Selection {
                    anchor: offset,
                    head: offset + range.len(),
                }
            }
            AddCursor::Clear => unreachable!(),
        };
        if !self.selections().any(|s| overlap(s, next)) {
            self.secondary.push(self.selection);
            self.selection = next;
        }
    }

    pub fn clipboard_text(&self) -> String {
        let mut selections = self.selections().collect::<Vec<_>>();
        selections.sort_by_key(|s| s.range().start);
        selections
            .iter()
            .map(|s| self.text.slice(s.range()).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn paste(&mut self, text: &str) {
        if self.has_multiple() {
            let parts = text.lines().take(MAX_CURSORS + 1).collect::<Vec<_>>();
            if parts.len() == self.secondary.len() + 1 {
                self.apply_multiple(|_, _, i| parts[i].to_string());
                return;
            }
        }
        self.insert(text);
    }

    pub(super) fn surround_multiple(&mut self, open: char, close: char) {
        let mut selections = self
            .selections()
            .map(|s| (s, s == self.selection))
            .collect::<Vec<_>>();
        selections.sort_by_key(|(s, _)| s.range().start);
        self.begin_edit_group();
        for (index, (s, _)) in selections.iter_mut().enumerate().rev() {
            self.set_selection(s.anchor, s.head);
            self.surround(open, close);
            let shift = 2 * index + 1;
            s.head += shift;
            s.anchor += shift;
        }
        self.install(selections);
        self.end_edit_group();
    }

    /// Run each line operation once per affected block. Process bottom-up so
    /// edits cannot invalidate unvisited offsets. Adjacent moves travel together.
    pub(super) fn edit_multiple_lines(&mut self, command: super::LineCommand) {
        use super::LineCommand::*;
        let join = usize::from(matches!(command, MoveUp | MoveDown | Delete));
        let mut selections = self.selections().collect::<Vec<_>>();
        selections.sort_by_key(|s| s.range().start);
        let mut groups: Vec<(usize, Selection, bool)> = Vec::new();
        for s in selections {
            let range = s.range();
            let first = self.position(range.start).line;
            let end = self.position(range.end);
            let last = end.line - usize::from(end.line > first && end.column == 0);
            if let Some((bottom, previous, active)) = groups.last_mut()
                && first <= *bottom + join
            {
                if first == *bottom
                    && first == last
                    && self.position(previous.range().start).line == first
                {
                    // Coalesce multiple carets on the same row without selecting
                    // the intervening text (typing must not erase it).
                    if s == self.selection {
                        *previous = s;
                    }
                } else {
                    *bottom = last.max(*bottom);
                    *previous = Selection {
                        anchor: previous.range().start,
                        head: if *bottom + 1 < self.line_count() {
                            self.line_start(*bottom + 1)
                        } else {
                            self.len_chars()
                        },
                    };
                }
                *active |= s == self.selection;
            } else {
                groups.push((last, s, s == self.selection));
            }
        }
        let mut completed: Vec<(Selection, bool)> = Vec::new();
        self.begin_edit_group();
        for (_, s, primary) in groups.into_iter().rev() {
            let old = self.len_chars();
            self.set_selection(s.anchor, s.head);
            self.edit_lines(command);
            let delta = self.len_chars() as isize - old as isize;
            if delta != 0 {
                for (later, _) in &mut completed {
                    later.anchor = later.anchor.saturating_add_signed(delta);
                    later.head = later.head.saturating_add_signed(delta);
                }
            }
            completed.push((self.selection, primary));
        }
        self.install(completed);
        self.end_edit_group();
    }

    pub(super) fn move_multiple(&mut self, movement: Movement, extend: bool) {
        let mut moved = Vec::new();
        let selections = self.selections().collect::<Vec<_>>();
        let primary = selections.len() - 1;
        for (i, s) in selections.into_iter().enumerate() {
            self.set_selection(s.anchor, s.head);
            self.move_cursor(movement, extend);
            moved.push((self.selection, i == primary));
        }
        self.install(moved);
    }

    fn install(&mut self, mut items: Vec<(Selection, bool)>) {
        items.sort_by_key(|(s, _)| s.range().start);
        let mut merged: Vec<(Selection, bool)> = Vec::new();
        for (s, primary) in items {
            if let Some((last, active)) = merged.last_mut()
                && overlap(*last, s)
            {
                let left = last.range().start.min(s.range().start);
                let right = last.range().end.max(s.range().end);
                *last = Selection {
                    anchor: left,
                    head: right,
                };
                *active |= primary;
            } else {
                merged.push((s, primary));
            }
        }
        self.secondary.clear();
        for (s, primary) in merged {
            if primary {
                self.selection = s;
            } else {
                self.secondary.push(s);
            }
        }
        self.preferred_column = None;
    }

    pub(super) fn delete_multiple(&mut self, backwards: bool) {
        let mut edits = Vec::new();
        for s in self.selections() {
            let mut r = s.range();
            if r.is_empty() {
                if backwards {
                    r.start = self.previous_boundary(r.start);
                } else {
                    r.end = self.next_boundary(r.end);
                }
            }
            edits.push((
                Selection {
                    anchor: r.start,
                    head: r.end,
                },
                s == self.selection,
            ));
        }
        let before = self.snapshot();
        self.install(edits);
        self.apply_multiple_with(before, |_, _, _| (String::new(), None));
    }

    pub(super) fn apply_multiple(&mut self, replace: impl Fn(&Self, Selection, usize) -> String) {
        self.apply_multiple_with(self.snapshot(), |b, s, i| (replace(b, s, i), None));
    }

    /// Expand a template once per selection from the original document. The
    /// callback receives selected text, newline and up to 128 indent characters.
    /// Its caret is a scalar offset in that replacement. Validation is atomic.
    pub fn expand_selections(
        &mut self,
        expand: impl Fn(&str, &str, &str) -> (String, usize),
    ) -> bool {
        self.apply_multiple_with(self.snapshot(), |b, s, _| {
            let r = s.range();
            let start = b.line_start(b.position(r.start).line);
            let indent: String = b
                .text
                .slice(start..r.start)
                .chars()
                .take(128)
                .take_while(|c| matches!(c, ' ' | '\t'))
                .collect();
            let (text, caret) = expand(&b.text.slice(r).to_string(), b.newline(), &indent);
            (text, Some(caret))
        })
    }

    fn apply_multiple_with(
        &mut self,
        before: super::Snapshot,
        replace: impl Fn(&Self, Selection, usize) -> (String, Option<usize>),
    ) -> bool {
        let mut selections = self.selections().collect::<Vec<_>>();
        selections.sort_by_key(|s| s.range().start);
        let mut total = 0;
        let mut next = Vec::new();
        let mut edits = Vec::new();
        let mut added = 0;
        let mut removed = 0;
        for (i, s) in selections.into_iter().enumerate() {
            let r = s.range();
            let (text, caret) = replace(self, s, i);
            total += text.len();
            let len = text.chars().count();
            let caret = caret.unwrap_or(len);
            if total > MAX_INSERT_BYTES || caret > len {
                return false;
            }
            let offset = r.start - removed + added + caret;
            added += len;
            removed += r.len();
            next.push((
                Selection {
                    anchor: offset,
                    head: offset,
                },
                s == self.selection,
            ));
            edits.push((r, text));
        }
        let mut changed = false;
        for (range, text) in edits.into_iter().rev() {
            if self.text.slice(range.clone()) != text.as_str() {
                self.text.remove(range.clone());
                self.text.insert(range.start, &text);
                changed = true;
            }
        }
        if changed {
            if self.group.is_none() {
                self.push_undo(before);
                self.redo.clear();
            }
            self.revision = self.next_revision;
            self.next_revision += 1;
        }
        self.install(next);
        true
    }
}

fn overlap(a: Selection, b: Selection) -> bool {
    let a = a.range();
    let b = b.range();
    a == b || (a.start < b.end && b.start < a.end) || a.start == b.start
}

#[cfg(test)]
mod tests {
    use super::*;
    fn text(b: &EditorBuffer) -> String {
        b.text.to_string()
    }
    #[test]
    fn templates_keep_per_cursor_indent_carets_and_original_selections() {
        let mut b = EditorBuffer::with_text("  a\r\n\tb");
        b.set_selection(2, 3);
        b.toggle_cursor(7);
        assert!(!b.expand_selections(|s, _, _| (s.into(), 1)));
        assert_eq!(text(&b), "  a\r\n\tb");
        assert!(!b.undo());
        assert!(b.expand_selections(|s, newline, indent| {
            let prefix = format!("λ{s}{newline}{indent}");
            (format!("{prefix})"), prefix.chars().count())
        }));
        assert_eq!(text(&b), "  λa\r\n  )\r\n\tbλ\r\n\t)");
        b.insert("!");
        assert_eq!(text(&b), "  λa\r\n  !)\r\n\tbλ\r\n\t!)");
        assert!(b.undo() && b.undo());
        assert_eq!(text(&b), "  a\r\n\tb");
        assert_eq!(b.selection().head, 7);
        assert_eq!(b.selections().next().unwrap().range(), 2..3);
    }

    #[test]
    fn block_edits_are_applied_once_per_line_and_undo_together() {
        use crate::LineCommand::*;
        let mut b = EditorBuffer::with_text("a a\r\nb\r\na");
        for _ in 0..3 {
            b.add_cursor(AddCursor::NextMatch);
        }
        b.surround('(', ')');
        assert_eq!(text(&b), "(a) (a)\r\nb\r\n(a)");
        assert_eq!(b.clipboard_text(), "a\na\na");
        b.edit_lines(ToggleComment);
        assert_eq!(text(&b), "// (a) (a)\r\nb\r\n// (a)");
        assert_eq!(b.selections().count(), 2);
        b.undo();
        assert_eq!(b.selections().count(), 3);
        b.undo();
        assert!(!b.is_dirty());
        b.edit_lines(Delete);
        assert_eq!(text(&b), "b");
        b.insert("!");
        assert_eq!(text(&b), "!b!");
    }
    #[test]
    fn adjacent_carets_move_as_a_block() {
        let mut b = EditorBuffer::with_text("a\nb\nc\nd");
        b.set_selection(2, 2);
        b.add_cursor(AddCursor::Below);
        b.edit_lines(crate::LineCommand::MoveDown);
        assert_eq!(text(&b), "a\nd\nb\nc");
        b.undo();
        assert_eq!(b.selections().count(), 2);
    }
    #[test]
    fn next_occurrence_wraps_across_unicode_rope_slices() {
        let gap = "🦀".repeat(40_000);
        let mut b = EditorBuffer::with_text(&format!("🐈α{gap}🐈α{gap}🐈α"));
        b.set_selection(40_002, 40_004);
        b.add_cursor(AddCursor::NextMatch);
        assert_eq!(b.selection().range(), 80_004..80_006);
        b.add_cursor(AddCursor::NextMatch);
        assert_eq!(b.selection().range(), 0..2);
        b.add_cursor(AddCursor::NextMatch);
        assert_eq!(b.selections().count(), 3);
    }

    #[test]
    fn occurrences_wrap_atomic_history_and_paste() {
        let mut b = EditorBuffer::with_text("λa λa λa");
        b.set_selection(3, 3);
        for _ in 0..5 {
            b.add_cursor(AddCursor::NextMatch);
        }
        assert_eq!(b.clipboard_text(), "λa\nλa\nλa");
        b.insert("🌎");
        assert_eq!(text(&b), "🌎 🌎 🌎");
        assert_eq!(b.cursor().column, 1);
        b.undo();
        assert!(!b.is_dirty());
        assert_eq!(b.selections().count(), 3);
        b.paste("1\r\n2\r\n3");
        assert_eq!(text(&b), "1 2 3");
        assert!(!b.redo());
    }
    #[test]
    fn simultaneous_delete_preserves_graphemes_and_undo() {
        let mut b = EditorBuffer::with_text("👩‍💻\r\ne\u{301}");
        b.set_selection(3, 3);
        b.toggle_cursor(7);
        b.backspace();
        assert_eq!(text(&b), "\r\n");
        b.undo();
        assert_eq!(b.selection.head, 7);
        b.move_cursor(Movement::LineStart, false);
        b.insert(">");
        assert_eq!(text(&b), ">👩‍💻\r\n>e\u{301}");
    }
    #[test]
    fn adjacent_deletions_merge_duplicate_carets() {
        let mut b = EditorBuffer::with_text("abc");
        b.toggle_cursor(1);
        b.toggle_cursor(2);
        b.delete_forward();
        assert!(b.is_empty());
        assert!(!b.has_multiple());
        b.undo();
        assert_eq!(b.selections().count(), 3);
    }
}
