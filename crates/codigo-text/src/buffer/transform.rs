// SPDX-License-Identifier: MIT OR Apache-2.0
//! Whole-selection transforms (case, sorting lines, transposing) and bracket matching.

use super::Buffer;
use crate::edit::{Change, Edit};
use crate::motion;
use crate::selection::{Selection, Selections};

/// How the letters of the selection change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseChange {
    Upper,
    Lower,
    /// The first letter of every word upper case, the rest lower case.
    Title,
}

/// How the lines of the selection are put in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineOrder {
    Ascending,
    Descending,
    /// The same lines, last first.
    Reverse,
}

/// How far a bracket looks for its partner, in characters. Beyond this the pair is not drawn.
pub const BRACKET_SCAN_LIMIT: usize = 200_000;

const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if start {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
            start = false;
        } else {
            out.push(c);
            start = !(c == '\'' || c == '’');
        }
    }
    out
}

fn change(text: &str, case: CaseChange) -> String {
    match case {
        CaseChange::Upper => text.to_uppercase(),
        CaseChange::Lower => text.to_lowercase(),
        CaseChange::Title => title_case(text),
    }
}

/// Lines in the order the person expects: letters ignoring case first, so `b` sits between `a`
/// and `C`, and the exact text breaks ties so the order is stable.
fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

impl Buffer {
    /// Change the case of every selection, or of the word under an empty one.
    pub fn change_case(&mut self, case: CaseChange) -> Vec<Change> {
        let mut edits: Vec<Edit> = Vec::new();
        let mut covered = 0usize;
        for s in self.selections.iter() {
            let range = if s.is_empty() {
                let (a, b) = motion::word_range_at(&self.rope, s.head);
                a..b
            } else {
                s.range()
            };
            if range.is_empty() || range.start < covered {
                continue;
            }
            covered = range.end;
            let old = self.slice(range.clone());
            let new = change(&old, case);
            if new != old {
                edits.push(Edit::new(range, new));
            }
        }
        if edits.is_empty() {
            return Vec::new();
        }
        self.apply_edits(edits).unwrap_or_default()
    }

    /// The first and last line of the block the commands below work on: the lines the selections
    /// touch, from the first to the last. `None` when it is a single line.
    fn block_of_lines(&self) -> Option<(usize, usize)> {
        let lines = self.all_touched_lines();
        let (first, last) = (lines.first().copied()?, lines.last().copied()?);
        (last > first).then_some((first, last))
    }

    /// Replace the lines `first..=last` with `lines` and select them.
    fn replace_block(&mut self, first: usize, last: usize, lines: Vec<String>) -> Vec<Change> {
        let start = self.line_start(first);
        let end = self.line_end(last);
        let text = lines.join("\n");
        if self.slice(start..end) == text {
            return Vec::new();
        }
        let before = self.selections.clone();
        let after = Selections::single(Selection::new(start, start + text.chars().count()));
        self.commit(vec![Edit::new(start..end, text)], before, after, false)
            .unwrap_or_default()
    }

    /// Put the selected lines in order. One line is left as it is.
    pub fn sort_lines(&mut self, order: LineOrder) -> Vec<Change> {
        let Some((first, last)) = self.block_of_lines() else {
            return Vec::new();
        };
        let mut lines: Vec<String> = (first..=last).map(|l| self.line_text(l)).collect();
        match order {
            LineOrder::Ascending => lines.sort_by(|a, b| compare(a, b)),
            LineOrder::Descending => lines.sort_by(|a, b| compare(b, a)),
            LineOrder::Reverse => lines.reverse(),
        }
        self.replace_block(first, last, lines)
    }

    /// Write the indentation of every line as `to`, a tab counting for `tab_width` columns, and
    /// type with `to` from now on. Only the whitespace at the start of a line changes.
    pub fn convert_indentation(&mut self, to: super::Indent) -> Vec<Change> {
        let width = self.tab_width.max(1);
        let mut edits: Vec<Edit> = Vec::new();
        for line in 0..self.line_count() {
            let text = self.line_text(line);
            let lead: String = text
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            if lead.is_empty() {
                continue;
            }
            let columns = lead.chars().fold(0usize, |col, c| {
                if c == '\t' {
                    (col / width + 1) * width
                } else {
                    col + 1
                }
            });
            let new = match to {
                super::Indent::Tabs => "\t".repeat(columns / width) + &" ".repeat(columns % width),
                super::Indent::Spaces(_) => " ".repeat(columns),
            };
            if new != lead {
                let start = self.line_start(line);
                edits.push(Edit::new(start..start + lead.chars().count(), new));
            }
        }
        self.indent = to;
        if edits.is_empty() {
            return Vec::new();
        }
        self.apply_edits(edits).unwrap_or_default()
    }

    /// Remove the lines that repeat an earlier one in the selection, keeping the first.
    pub fn remove_duplicate_lines(&mut self) -> Vec<Change> {
        let Some((first, last)) = self.block_of_lines() else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        let lines: Vec<String> = (first..=last)
            .map(|l| self.line_text(l))
            .filter(|t| seen.insert(t.clone()))
            .collect();
        if lines.len() == last - first + 1 {
            return Vec::new();
        }
        self.replace_block(first, last, lines)
    }

    /// Swap the two characters around each caret (at the end of a line, the last two).
    pub fn transpose_chars(&mut self) -> Vec<Change> {
        let mut edits: Vec<Edit> = Vec::new();
        let mut carets: Vec<usize> = Vec::new();
        let mut covered = 0usize;
        for s in self.selections.iter() {
            if !s.is_empty() {
                continue;
            }
            let line = self.line_of(s.head);
            let (start, end) = (self.line_start(line), self.line_end(line));
            let at = if s.head >= end { end } else { s.head + 1 };
            if at < start + 2 || at > end || at - 2 < covered {
                continue;
            }
            let pair = self.slice(at - 2..at);
            let swapped: String = pair.chars().rev().collect();
            edits.push(Edit::new(at - 2..at, swapped));
            carets.push(at);
            covered = at;
        }
        if edits.is_empty() {
            return Vec::new();
        }
        let before = self.selections.clone();
        let after = Selections::from_vec(
            carets.into_iter().map(Selection::caret).collect(),
            before.primary_index().min(edits.len() - 1),
        );
        self.commit(edits, before, after, false).unwrap_or_default()
    }

    // --- Brackets -----------------------------------------------------------------------------

    /// The bracket next to `idx` (the one right after it, else the one right before it) and its
    /// partner, as character offsets, or `None` when there is no bracket or no partner within
    /// [`BRACKET_SCAN_LIMIT`] characters. Only the same kind of bracket is counted, so `(` finds
    /// its `)` whatever sits between them.
    pub fn matching_bracket(&self, idx: usize) -> Option<(usize, usize)> {
        let len = self.len_chars();
        let probe = |at: usize| -> Option<(usize, usize)> {
            if at >= len {
                return None;
            }
            let c = self.rope.get_char(at)?;
            for (open, close) in PAIRS {
                if c == open {
                    return self.scan(at, open, close, true).map(|m| (at, m));
                }
                if c == close {
                    return self.scan(at, close, open, false).map(|m| (at, m));
                }
            }
            None
        };
        probe(idx).or_else(|| idx.checked_sub(1).and_then(probe))
    }

    /// From the bracket at `at` (kind `own`), find the one of kind `other` that balances it.
    fn scan(&self, at: usize, own: char, other: char, forward: bool) -> Option<usize> {
        let mut depth = 0usize;
        if forward {
            for (n, c) in self.rope.chars_at(at).enumerate().take(BRACKET_SCAN_LIMIT) {
                if c == own {
                    depth += 1;
                } else if c == other {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(at + n);
                    }
                }
            }
        } else {
            let mut chars = self.rope.chars_at(at + 1);
            let mut n = 0usize;
            while let Some(c) = chars.prev() {
                if n >= BRACKET_SCAN_LIMIT {
                    break;
                }
                if c == own {
                    depth += 1;
                } else if c == other {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(at - n);
                    }
                }
                n += 1;
            }
        }
        None
    }

    /// Move each caret to the bracket that matches the one beside it, or select up to it.
    pub fn go_to_matching_bracket(&mut self, extend: bool) {
        let items: Vec<Selection> = self
            .selections
            .iter()
            .map(|s| match self.matching_bracket(s.head) {
                Some((bracket, partner)) => {
                    // Land after a closing bracket and before an opening one, as the eye reads it.
                    let to = if partner > bracket {
                        partner + 1
                    } else {
                        partner
                    };
                    Selection::new(if extend { s.anchor } else { to }, to)
                }
                None => *s,
            })
            .collect();
        let primary = self.selections.primary_index();
        self.selections = Selections::from_vec(items, primary);
        self.history.seal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(text: &str) -> Buffer {
        Buffer::from_text(text)
    }

    fn select(b: &mut Buffer, from: usize, to: usize) {
        b.set_selections(Selections::single(Selection::new(from, to)));
    }

    #[test]
    fn indentation_converts_between_tabs_and_spaces_by_columns() {
        let mut b = buf("a\n\tb\n    c\n  \td\n \te");
        b.tab_width = 4;
        let changes = b.convert_indentation(super::super::Indent::Spaces(4));
        assert!(!changes.is_empty());
        assert_eq!(b.text(), "a\n    b\n    c\n    d\n    e");
        assert_eq!(b.indent, super::super::Indent::Spaces(4));
        b.convert_indentation(super::super::Indent::Tabs);
        assert_eq!(b.text(), "a\n\tb\n\tc\n\td\n\te");
        // Text after the indent is never touched, and a converted buffer converts to no change.
        let mut b = buf("x\t y\n\tz  ");
        assert!(b.convert_indentation(super::super::Indent::Tabs).is_empty());
        assert_eq!(b.text(), "x\t y\n\tz  ");
        // One undo puts it all back.
        let mut b = buf("\ta\n\t\tb");
        b.convert_indentation(super::super::Indent::Spaces(4));
        b.undo();
        assert_eq!(b.text(), "\ta\n\t\tb");
    }

    #[test]
    fn changing_the_line_ending_leaves_the_text_unsaved() {
        let mut b = buf("a\nb");
        b.mark_saved();
        assert!(!b.is_dirty());
        assert!(b.convert_line_ending(crate::LineEnding::CrLf));
        assert!(b.is_dirty());
        assert_eq!(b.line_ending(), crate::LineEnding::CrLf);
        assert!(!b.convert_line_ending(crate::LineEnding::CrLf));
    }

    #[test]
    fn case_changes_the_selection_or_the_word_under_the_caret() {
        let mut b = buf("hello big world");
        select(&mut b, 0, 5);
        b.change_case(CaseChange::Upper);
        assert_eq!(b.text(), "HELLO big world");
        b.set_cursor(8);
        b.change_case(CaseChange::Upper);
        assert_eq!(b.text(), "HELLO BIG world");
        select(&mut b, 0, 15);
        b.change_case(CaseChange::Title);
        assert_eq!(b.text(), "Hello Big World");
        b.change_case(CaseChange::Lower);
        assert_eq!(b.text(), "hello big world");
    }

    #[test]
    fn upper_case_that_changes_the_length_keeps_the_text_intact() {
        let mut b = buf("straße x");
        select(&mut b, 0, 6);
        b.change_case(CaseChange::Upper);
        assert_eq!(b.text(), "STRASSE x");
        b.undo();
        assert_eq!(b.text(), "straße x");
    }

    #[test]
    fn title_case_keeps_apostrophes_inside_a_word() {
        assert_eq!(title_case("don't PANIC now"), "Don't Panic Now");
    }

    #[test]
    fn sorting_orders_the_touched_lines_and_undoes_in_one_step() {
        let mut b = buf("zeta\nAlpha\nbeta\ngamma");
        select(&mut b, 0, 21);
        b.sort_lines(LineOrder::Ascending);
        assert_eq!(b.text(), "Alpha\nbeta\ngamma\nzeta");
        b.sort_lines(LineOrder::Descending);
        assert_eq!(b.text(), "zeta\ngamma\nbeta\nAlpha");
        b.sort_lines(LineOrder::Reverse);
        assert_eq!(b.text(), "Alpha\nbeta\ngamma\nzeta");
        b.undo();
        assert_eq!(b.text(), "zeta\ngamma\nbeta\nAlpha");
    }

    #[test]
    fn one_line_is_not_sorted() {
        let mut b = buf("b\na");
        b.set_cursor(0);
        assert!(b.sort_lines(LineOrder::Ascending).is_empty());
        assert_eq!(b.text(), "b\na");
    }

    #[test]
    fn duplicate_lines_are_removed_keeping_the_first() {
        let mut b = buf("a\nb\na\nc\nb");
        select(&mut b, 0, 9);
        b.remove_duplicate_lines();
        assert_eq!(b.text(), "a\nb\nc");
        assert!(b.remove_duplicate_lines().is_empty());
    }

    #[test]
    fn transpose_swaps_around_the_caret_and_at_the_end_of_the_line() {
        let mut b = buf("abcd");
        b.set_cursor(2);
        b.transpose_chars();
        assert_eq!(b.text(), "acbd");
        assert_eq!(b.primary().head, 3);
        b.set_cursor(4);
        b.transpose_chars();
        assert_eq!(b.text(), "acdb");
        b.set_cursor(0);
        assert!(b.transpose_chars().is_empty());
    }

    #[test]
    fn a_bracket_finds_its_partner_through_nesting_in_both_directions() {
        let b = buf("f(a, [b, (c)], d) + 1");
        assert_eq!(b.matching_bracket(1), Some((1, 16)));
        assert_eq!(b.matching_bracket(16), Some((16, 1)));
        // Just after the closing bracket counts too, as the caret sits there.
        assert_eq!(b.matching_bracket(17), Some((16, 1)));
        assert_eq!(b.matching_bracket(6), Some((5, 12)));
        assert_eq!(b.matching_bracket(9), Some((9, 11)));
        assert_eq!(b.matching_bracket(0), None);
    }

    #[test]
    fn an_unbalanced_bracket_has_no_partner() {
        let b = buf("fn main() { let a = [1, 2;");
        assert_eq!(b.matching_bracket(11), None);
        assert_eq!(b.matching_bracket(21), None);
    }

    #[test]
    fn go_to_matching_bracket_moves_or_selects() {
        let mut b = buf("x = (1 + 2) * 3");
        b.set_cursor(4);
        b.go_to_matching_bracket(false);
        assert_eq!(b.primary().head, 11);
        b.go_to_matching_bracket(false);
        assert_eq!(b.primary().head, 4);
        b.set_cursor(4);
        b.go_to_matching_bracket(true);
        let s = b.primary();
        assert_eq!((s.anchor, s.head), (4, 11));
    }

    #[test]
    fn the_scan_is_bounded() {
        let text = format!("({})", " ".repeat(BRACKET_SCAN_LIMIT + 10));
        let b = buf(&text);
        assert_eq!(b.matching_bracket(0), None);
    }
}
