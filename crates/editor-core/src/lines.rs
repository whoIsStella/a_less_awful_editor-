//! Whole-line edits use one history entry, including both selection endpoints.
use super::EditorBuffer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCommand {
    MoveUp,
    MoveDown,
    DuplicateAbove,
    DuplicateBelow,
    Delete,
    Select,
    Indent,
    Outdent,
    ToggleComment,
    ToggleHashComment,
}

impl EditorBuffer {
    /// Copy only the indentation to the left of the insertion point.
    pub fn newline_with_indent(&mut self) {
        if self.has_multiple() {
            self.apply_multiple(|b, s, _| b.indentation(s.range().start));
            return;
        }
        self.insert(&self.indentation(self.selection.range().start));
    }
    fn indentation(&self, offset: usize) -> String {
        let start = self.line_start(self.position(offset).line);
        let mut insertion = self.newline.to_owned();
        insertion.extend(
            self.text
                .slice(start..offset)
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t')),
        );
        insertion
    }

    /// Keep the original selection inside the new pair, including its direction.
    pub fn surround(&mut self, open: char, close: char) {
        if self.has_multiple() {
            self.surround_multiple(open, close);
            return;
        }
        let selection = self.selection;
        let replacement = format!("{open}{}{close}", self.text.slice(selection.range()));
        self.replace_range(selection.range(), &replacement);
        self.set_selection(selection.anchor + 1, selection.head + 1);
    }

    fn content_end(&self, line: usize) -> usize {
        self.line_start(line) + self.line_content(line).unwrap().chars().count()
    }

    pub fn edit_lines(&mut self, command: LineCommand) {
        use LineCommand::*;
        if self.has_multiple() {
            self.edit_multiple_lines(command);
            return;
        }
        let selection = self.selection;
        let range = selection.range();
        let first = self.position(range.start).line;
        let end = self.position(range.end);
        // A selection ending at column zero excludes that row.
        let last = end.line - usize::from(end.line > first && end.column == 0);
        let start = self.line_start(first);
        let has_next = last + 1 < self.line_count();
        let after = if has_next {
            self.line_start(last + 1)
        } else {
            self.len_chars()
        };
        let full_end = range.end == after && has_next;

        let new_start = match command {
            Select => {
                self.set_selection(start, after);
                return;
            }
            Delete => {
                let from = if !has_next && first > 0 {
                    self.content_end(first - 1)
                } else {
                    start
                };
                self.replace_range(from..after, "");
                return;
            }
            Indent | Outdent | ToggleComment | ToggleHashComment => {
                self.edit_prefixes(start, after, command);
                return;
            }
            DuplicateAbove | DuplicateBelow => {
                let mut copy = self.text.slice(start..after).to_string();
                let (at, target) = if has_next {
                    (
                        start,
                        if command == DuplicateAbove {
                            start
                        } else {
                            after
                        },
                    )
                } else {
                    copy.insert_str(0, self.newline);
                    (
                        after,
                        if command == DuplicateAbove {
                            start
                        } else {
                            after + self.newline.len()
                        },
                    )
                };
                self.replace_range(at..at, &copy);
                target
            }
            MoveUp | MoveDown => {
                let body_end = self.content_end(last);
                // Rotate the block past its neighbour, retaining the separator
                // between them even if one side has no final newline.
                let (from, left_end, right_start, to) = match command {
                    MoveUp if first > 0 => (
                        self.line_start(first - 1),
                        self.content_end(first - 1),
                        start,
                        body_end,
                    ),
                    MoveDown if has_next && after < self.len_chars() => {
                        (start, body_end, after, self.content_end(last + 1))
                    }
                    _ => return,
                };
                let replacement = format!(
                    "{}{}{}",
                    self.text.slice(right_start..to),
                    self.text.slice(left_end..right_start),
                    self.text.slice(from..left_end)
                );
                self.replace_range(from..to, &replacement);
                if command == MoveUp {
                    from
                } else {
                    from + to - left_end
                }
            }
        };
        let map = |offset| {
            if full_end && offset == after {
                let line = self.position(new_start).line + last - first + 1;
                self.text.line_to_char(line.min(self.line_count()))
            } else {
                new_start + (offset - start)
            }
        };
        self.set_selection(map(selection.anchor), map(selection.head));
    }

    fn edit_prefixes(&mut self, start: usize, after: usize, command: LineCommand) {
        use LineCommand::*;
        let block = self.text.slice(start..after);
        let prefix = if command == ToggleHashComment {
            "# "
        } else {
            "// "
        };
        let marker = prefix.trim_end();
        let uncomment = matches!(command, ToggleComment | ToggleHashComment)
            && block.lines().all(|line| {
                let chars = line.chars().skip_while(|c| c.is_whitespace());
                let mut prefix = chars.take(marker.len()).peekable();
                prefix.peek().is_none() || prefix.eq(marker.chars())
            });
        let mut selection = self.selection;
        let mut result = String::new();
        let mut offset = start;
        let mut target = start;
        for line in self.text.slice(start..after).lines() {
            if offset == after && start != after {
                break;
            }
            let (column, removed, prefix) = match command {
                Indent => (0, 0, "\t"),
                Outdent if line.get_char(0) == Some('\t') => (0, 1, ""),
                Outdent => (
                    0,
                    line.chars().take(4).take_while(|c| *c == ' ').count(),
                    "",
                ),
                ToggleComment | ToggleHashComment => {
                    match line.chars().position(|c| !c.is_whitespace()) {
                        None => (0, 0, ""),
                        Some(i) if uncomment => (
                            i,
                            marker.len()
                                + usize::from(line.get_char(i + marker.len()) == Some(' ')),
                            "",
                        ),
                        Some(i) => (i, 0, prefix),
                    }
                }
                _ => unreachable!(),
            };
            let added = prefix.len(); // ASCII only
            for (old, new) in [
                (self.selection.anchor, &mut selection.anchor),
                (self.selection.head, &mut selection.head),
            ] {
                if old >= offset && old <= offset + line.len_chars() {
                    let relative = old - offset;
                    *new = target
                        + if relative < column {
                            relative
                        } else {
                            column + added + (relative - column).saturating_sub(removed)
                        };
                }
            }
            for chunk in line.slice(..column).chunks() {
                result.push_str(chunk);
            }
            result.push_str(prefix);
            for chunk in line.slice(column + removed..).chunks() {
                result.push_str(chunk);
            }
            offset += line.len_chars();
            target += line.len_chars() + added - removed;
        }
        self.replace_range(start..after, &result);
        self.set_selection(selection.anchor, selection.head);
    }
}

#[cfg(test)]
mod tests {
    use super::{EditorBuffer, LineCommand::*};
    fn text(b: &EditorBuffer) -> String {
        b.text_in_range(0..b.len_chars()).unwrap()
    }

    #[test]
    fn reversed_block_excludes_next_line_and_tracks_history() {
        let mut b = EditorBuffer::with_text("λ\r\nβ\n👋\r\nlast");
        b.set_selection(8, 3);
        let before = b.selection();
        b.edit_lines(MoveDown);
        assert_eq!(text(&b), "λ\r\nlast\r\nβ\n👋");
        assert_eq!(b.selected_text(), "β\n👋");
        assert!(b.selection().anchor > b.selection().head);
        assert!(b.undo());
        assert_eq!(b.selection(), before);
        assert!(!b.is_dirty());
        assert!(b.redo());
        b.edit_lines(MoveUp);
        assert_eq!(text(&b), "λ\r\nβ\n👋\r\nlast");
    }

    #[test]
    fn duplicate_final_block_without_adding_trailing_newline() {
        for command in [DuplicateAbove, DuplicateBelow] {
            let mut b = EditorBuffer::with_text("a\r\nβγ");
            b.set_selection(5, 4);
            b.edit_lines(command);
            assert_eq!(text(&b), "a\r\nβγ\r\nβγ");
            assert_eq!(b.selected_text(), "γ");
            assert_eq!(
                b.cursor().line,
                if command == DuplicateBelow { 2 } else { 1 }
            );
            b.edit_lines(Delete);
            assert_eq!(text(&b), "a\r\nβγ");
        }
    }

    #[test]
    fn indentation_tracks_both_ends_and_ignores_exclusive_row() {
        let mut b = EditorBuffer::with_text("  λ\r\n\tX\nnext");
        b.set_selection(8, 1);
        b.edit_lines(Outdent);
        assert_eq!(text(&b), "λ\r\nX\nnext");
        assert_eq!(b.selected_text(), "λ\r\nX\n");
        b.edit_lines(Indent);
        assert_eq!(text(&b), "\tλ\r\n\tX\nnext");
        assert_eq!(b.selected_text(), "λ\r\n\tX\n");
        assert!(b.undo() && b.undo() && !b.is_dirty());
    }

    #[test]
    fn boundary_moves_do_not_dirty_or_drop_redo() {
        let mut b = EditorBuffer::with_text("abc\n");
        b.edit_lines(Select);
        b.edit_lines(DuplicateBelow);
        assert_eq!(b.selection().range(), 4..8);
        b.undo();
        for op in [MoveUp, MoveDown, Outdent] {
            b.edit_lines(op);
        }
        assert!(!b.is_dirty());
        assert!(b.redo());
    }

    #[test]
    fn newline_only_copies_leading_whitespace_before_selection() {
        let mut b = EditorBuffer::with_text("\t β\r\n  x");
        b.set_selection(3, 3);
        b.newline_with_indent();
        assert_eq!(text(&b), "\t β\r\n\t \r\n  x");
        b.undo();
        b.set_selection(3, 1);
        b.newline_with_indent();
        assert_eq!(text(&b), "\t\r\n\t\r\n  x");
    }

    #[test]
    fn mixed_comment_block_round_trips_without_touching_empty_lines() {
        let original = "  α\r\n\t// β\n\nend";
        let mut b = EditorBuffer::with_text(original);
        b.set_selection(12, 2);
        b.edit_lines(ToggleComment);
        assert_eq!(text(&b), "  // α\r\n\t// // β\n\nend");
        b.edit_lines(ToggleComment);
        assert_eq!(text(&b), original);
        assert_eq!(b.selection().head, 2);
        assert!(b.undo() && b.undo() && !b.is_dirty());
    }

    #[test]
    fn pairs_wrap_reversed_selection_and_place_empty_caret_inside() {
        let mut b = EditorBuffer::with_text("xλ");
        b.set_selection(2, 1);
        b.surround('(', ')');
        assert_eq!(text(&b), "x(λ)");
        assert_eq!(b.selected_text(), "λ");
        assert_eq!(b.selection().head, 2);
        b.undo();
        b.set_selection(0, 0);
        b.surround('{', '}');
        b.insert("y");
        assert_eq!(text(&b), "{y}xλ");
    }

    #[test]
    fn python_comments_preserve_spaces_and_empty_lines_across_cursors() {
        let mut b = EditorBuffer::with_text("   one\r\n\r\n  二");
        b.toggle_cursor(b.len_chars());
        b.edit_lines(ToggleHashComment);
        assert_eq!(
            b.text_in_range(0..b.len_chars()).unwrap(),
            "   # one\r\n\r\n  # 二"
        );
        b.edit_lines(ToggleHashComment);
        assert_eq!(
            b.text_in_range(0..b.len_chars()).unwrap(),
            "   one\r\n\r\n  二"
        );
    }
}
