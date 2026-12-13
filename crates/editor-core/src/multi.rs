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
                let source = self.text.to_string();
                let split = self.text.char_to_byte(range.end);
                let mut taken = self.selections().map(|s| s.range()).collect::<Vec<_>>();
                taken.sort_by_key(|r| r.start);
                let Some(offset) = source[split..]
                    .match_indices(&query)
                    .map(|(i, _)| i + split)
                    .chain(source[..split].match_indices(&query).map(|(i, _)| i))
                    .map(|i| self.text.byte_to_char(i))
                    .find(|start| {
                        let i = taken.partition_point(|r| r.end <= *start);
                        taken.get(i).is_none_or(|r| r.start >= start + range.len())
                    })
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
            let parts = text.lines().collect::<Vec<_>>();
            if parts.len() == self.secondary.len() + 1 {
                self.apply_multiple(|_, _, i| parts[i].to_string());
                return;
            }
        }
        self.insert(text);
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
        self.apply_multiple_with(before, |_, _, _| String::new());
    }

    pub(super) fn apply_multiple(&mut self, replace: impl Fn(&Self, Selection, usize) -> String) {
        self.apply_multiple_with(self.snapshot(), replace);
    }

    fn apply_multiple_with(
        &mut self,
        before: super::Snapshot,
        replace: impl Fn(&Self, Selection, usize) -> String,
    ) {
        let mut selections = self.selections().collect::<Vec<_>>();
        selections.sort_by_key(|s| s.range().start);
        let mut total = 0;
        let mut next = Vec::new();
        let mut edits = Vec::new();
        let mut added = 0;
        let mut removed = 0;
        for (i, s) in selections.into_iter().enumerate() {
            let r = s.range();
            let text = replace(self, s, i);
            total += text.len();
            if total > MAX_INSERT_BYTES {
                return;
            }
            added += text.chars().count();
            let offset = r.start - removed + added;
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
