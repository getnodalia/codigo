// SPDX-License-Identifier: MIT OR Apache-2.0
//! Code folding: which blocks can fold, and which are folded.
//!
//! A block is found by its indentation: a line followed by deeper lines starts one, and it runs
//! to the last non-blank line before the indentation comes back. That needs no grammar, so it
//! works in every language and in a file that does not parse. Folded blocks are remembered by the
//! line they start on and the text of that line, so they follow the text when lines are added or
//! removed above them and are dropped when their first line is edited.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::buffer::Buffer;

/// Past this many lines nothing folds: finding the blocks would be done on every key press.
pub const FOLD_LINE_LIMIT: usize = 200_000;

/// A block of lines that can fold. The line `start` stays visible; `start + 1` to `end` hide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldRegion {
    pub start: usize,
    pub end: usize,
}

impl FoldRegion {
    pub fn lines_hidden(&self) -> usize {
        self.end - self.start
    }

    pub fn contains(&self, line: usize) -> bool {
        line >= self.start && line <= self.end
    }
}

fn indent_cells(text: &str, tab: usize) -> Option<usize> {
    let mut cells = 0usize;
    for c in text.chars() {
        match c {
            ' ' => cells += 1,
            '\t' => cells += tab - cells % tab,
            '\r' | '\n' => return None,
            _ => return Some(cells),
        }
    }
    None
}

/// Every block of `buffer` that can fold, ordered by the line it starts on.
pub fn regions(buffer: &Buffer) -> Vec<FoldRegion> {
    let lines = buffer.line_count();
    if lines > FOLD_LINE_LIMIT {
        return Vec::new();
    }
    let tab = buffer.tab_width.max(1);
    let mut out: Vec<FoldRegion> = Vec::new();
    // Open blocks: the indentation of the line that opens it and its line.
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut last_text_line = 0usize;
    for (line, text) in buffer.rope().lines().enumerate() {
        let text = text.to_string();
        let Some(indent) = indent_cells(&text, tab) else {
            continue;
        };
        while let Some((open_indent, open_line)) = stack.last().copied() {
            if indent > open_indent {
                break;
            }
            stack.pop();
            if last_text_line > open_line {
                out.push(FoldRegion {
                    start: open_line,
                    end: last_text_line,
                });
            }
        }
        stack.push((indent, line));
        last_text_line = line;
    }
    while let Some((_, open_line)) = stack.pop() {
        if last_text_line > open_line {
            out.push(FoldRegion {
                start: open_line,
                end: last_text_line,
            });
        }
    }
    out.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    out
}

fn hash_of(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.trim().hash(&mut h);
    h.finish()
}

#[derive(Clone, Copy, Debug)]
struct Folded {
    start: usize,
    header: u64,
}

/// The folds of one view of a file.
#[derive(Clone, Debug, Default)]
pub struct Folds {
    revision: Option<u64>,
    lines: usize,
    regions: Vec<FoldRegion>,
    folded: Vec<Folded>,
    /// Hidden line ranges (inclusive), sorted and merged.
    hidden: Vec<(usize, usize)>,
    /// Changes whenever the hidden lines do, so a layout cache knows to start over.
    key: u64,
}

impl Folds {
    /// Follow the text. Returns true when the blocks or the hidden lines changed.
    pub fn sync(&mut self, buffer: &Buffer) -> bool {
        if self.revision == Some(buffer.revision()) {
            return false;
        }
        let lines = buffer.line_count();
        let delta = lines as isize - self.lines as isize;
        let first_sync = self.revision.is_none();
        self.revision = Some(buffer.revision());
        self.lines = lines;
        let old_regions = std::mem::take(&mut self.regions);
        self.regions = regions(buffer);
        let kept: Vec<Folded> = self
            .folded
            .iter()
            .filter_map(|f| {
                let find = |start: usize| -> Option<Folded> {
                    let region = self.regions.iter().find(|r| r.start == start)?;
                    let text = buffer.line_text(region.start);
                    (hash_of(&text) == f.header).then_some(Folded {
                        start,
                        header: f.header,
                    })
                };
                find(f.start).or_else(|| {
                    let moved = usize::try_from(f.start as isize + delta).ok()?;
                    find(moved)
                })
            })
            .collect();
        let changed = kept.len() != self.folded.len()
            || kept
                .iter()
                .zip(&self.folded)
                .any(|(a, b)| a.start != b.start)
            || old_regions != self.regions;
        self.folded = kept;
        let hidden_changed = self.rebuild();
        changed || hidden_changed || first_sync
    }

    fn rebuild(&mut self) -> bool {
        let mut hidden: Vec<(usize, usize)> = Vec::new();
        for f in &self.folded {
            if let Some(r) = self.regions.iter().find(|r| r.start == f.start) {
                hidden.push((r.start + 1, r.end));
            }
        }
        hidden.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(hidden.len());
        for (a, b) in hidden {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let changed = merged != self.hidden;
        if changed {
            self.hidden = merged;
            self.key += 1;
        }
        changed
    }

    /// A number that changes whenever the set of hidden lines does.
    pub fn key(&self) -> u64 {
        self.key
    }

    /// Whether any line is hidden.
    pub fn any_hidden(&self) -> bool {
        !self.hidden.is_empty()
    }

    pub fn hidden_ranges(&self) -> &[(usize, usize)] {
        &self.hidden
    }

    pub fn is_hidden(&self, line: usize) -> bool {
        self.hidden_range_of(line).is_some()
    }

    /// The hidden range that holds `line`.
    pub fn hidden_range_of(&self, line: usize) -> Option<(usize, usize)> {
        let at = self.hidden.partition_point(|(a, _)| *a <= line);
        let (a, b) = *self.hidden.get(at.checked_sub(1)?)?;
        (line >= a && line <= b).then_some((a, b))
    }

    /// The block that starts on `line`.
    pub fn region_at(&self, line: usize) -> Option<FoldRegion> {
        let at = self.regions.partition_point(|r| r.start < line);
        self.regions.get(at).copied().filter(|r| r.start == line)
    }

    pub fn is_folded(&self, line: usize) -> bool {
        self.folded.iter().any(|f| f.start == line)
    }

    /// How many lines the fold that starts on `line` hides.
    pub fn hidden_count(&self, line: usize) -> usize {
        if self.is_folded(line) {
            self.region_at(line).map_or(0, |r| r.lines_hidden())
        } else {
            0
        }
    }

    pub fn fold(&mut self, buffer: &Buffer, line: usize) -> bool {
        if self.is_folded(line) || self.region_at(line).is_none() {
            return false;
        }
        self.folded.push(Folded {
            start: line,
            header: hash_of(&buffer.line_text(line)),
        });
        self.folded.sort_by_key(|f| f.start);
        self.rebuild();
        true
    }

    pub fn unfold(&mut self, line: usize) -> bool {
        let before = self.folded.len();
        self.folded.retain(|f| f.start != line);
        let changed = self.folded.len() != before;
        if changed {
            self.rebuild();
        }
        changed
    }

    pub fn toggle(&mut self, buffer: &Buffer, line: usize) -> bool {
        if self.is_folded(line) {
            self.unfold(line)
        } else {
            self.fold(buffer, line)
        }
    }

    /// Fold the block the caret is in: the one that starts on its line when there is one that is
    /// open, otherwise the innermost open block around it.
    pub fn fold_at(&mut self, buffer: &Buffer, line: usize) -> bool {
        if let Some(r) = self.region_at(line) {
            if !self.is_folded(r.start) {
                return self.fold(buffer, r.start);
            }
        }
        let inner = self
            .regions
            .iter()
            .filter(|r| r.contains(line) && r.start < line && !self.is_folded(r.start))
            .max_by_key(|r| r.start)
            .copied();
        match inner {
            Some(r) => self.fold(buffer, r.start),
            None => false,
        }
    }

    /// Open the folded block that starts on `line` or hides it.
    pub fn unfold_at(&mut self, line: usize) -> bool {
        if self.unfold(line) {
            return true;
        }
        self.reveal(line)
    }

    /// Open every fold that hides `line`.
    pub fn reveal(&mut self, line: usize) -> bool {
        let covering: Vec<usize> = self
            .folded
            .iter()
            .filter(|f| {
                self.regions
                    .iter()
                    .any(|r| r.start == f.start && line > r.start && line <= r.end)
            })
            .map(|f| f.start)
            .collect();
        if covering.is_empty() {
            return false;
        }
        self.folded.retain(|f| !covering.contains(&f.start));
        self.rebuild();
        true
    }

    pub fn fold_all(&mut self, buffer: &Buffer) {
        let starts: Vec<usize> = self.regions.iter().map(|r| r.start).collect();
        for start in starts {
            if !self.is_folded(start) {
                self.folded.push(Folded {
                    start,
                    header: hash_of(&buffer.line_text(start)),
                });
            }
        }
        self.folded.sort_by_key(|f| f.start);
        self.rebuild();
    }

    pub fn unfold_all(&mut self) {
        self.folded.clear();
        self.rebuild();
    }

    pub fn regions(&self) -> &[FoldRegion] {
        &self.regions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "fn a() {\n    one();\n    two();\n}\n\nfn b() {\n    if x {\n        y();\n\n        z();\n    }\n}\n";

    fn folds(text: &str) -> (Buffer, Folds) {
        let b = Buffer::from_text(text);
        let mut f = Folds::default();
        f.sync(&b);
        (b, f)
    }

    #[test]
    fn blocks_follow_the_indentation_and_leave_the_closing_line_visible() {
        let b = Buffer::from_text(CODE);
        let r = regions(&b);
        assert_eq!(
            r,
            vec![
                FoldRegion { start: 0, end: 2 },
                FoldRegion { start: 5, end: 10 },
                FoldRegion { start: 6, end: 9 },
            ]
        );
    }

    #[test]
    fn a_block_does_not_swallow_the_blank_lines_after_it() {
        let b = Buffer::from_text("a:\n  b\n\n\nc:\n  d\n");
        let r = regions(&b);
        assert_eq!(r[0], FoldRegion { start: 0, end: 1 });
        assert_eq!(r[1], FoldRegion { start: 4, end: 5 });
    }

    #[test]
    fn tabs_and_spaces_nest_by_width() {
        let mut b = Buffer::from_text("a\n\tb\n\t\tc\n");
        b.tab_width = 4;
        assert_eq!(regions(&b).len(), 2);
    }

    #[test]
    fn folding_hides_the_lines_after_the_first() {
        let (b, mut f) = folds(CODE);
        assert!(f.fold(&b, 5));
        assert!(f.is_hidden(6) && f.is_hidden(10));
        assert!(!f.is_hidden(5) && !f.is_hidden(11));
        assert_eq!(f.hidden_count(5), 5);
        assert!(!f.fold(&b, 5), "already folded");
        assert!(!f.fold(&b, 1), "not the start of a block");
        assert!(f.unfold(5));
        assert!(!f.any_hidden());
    }

    #[test]
    fn nested_folds_merge_and_open_one_at_a_time() {
        let (b, mut f) = folds(CODE);
        f.fold(&b, 6);
        f.fold(&b, 5);
        assert_eq!(f.hidden_ranges(), &[(6, 10)]);
        assert!(f.is_folded(6) && f.is_folded(5));
        f.unfold(5);
        assert_eq!(f.hidden_ranges(), &[(7, 9)]);
    }

    #[test]
    fn fold_at_takes_the_innermost_open_block_around_the_caret() {
        let (b, mut f) = folds(CODE);
        assert!(f.fold_at(&b, 8));
        assert!(f.is_folded(6) && !f.is_folded(5));
        assert!(
            f.fold_at(&b, 6),
            "the folded one is skipped, the outer one folds"
        );
        assert!(f.is_folded(5));
        assert!(!f.fold_at(&b, 3));
    }

    #[test]
    fn reveal_opens_every_fold_that_hides_a_line() {
        let (b, mut f) = folds(CODE);
        f.fold_all(&b);
        assert!(f.is_hidden(8));
        assert!(f.reveal(8));
        assert!(!f.is_hidden(8));
        assert!(f.is_hidden(1), "the first function stays folded");
        assert!(!f.reveal(8));
    }

    #[test]
    fn a_fold_follows_lines_added_above_it() {
        let (mut b, mut f) = folds(CODE);
        f.fold(&b, 5);
        b.set_cursor(0);
        b.insert_text("// a note\n");
        f.sync(&b);
        assert!(f.is_folded(6));
        assert!(f.is_hidden(7) && f.is_hidden(11));
        assert!(!f.is_hidden(5));
    }

    #[test]
    fn editing_the_first_line_of_a_fold_opens_it() {
        let (mut b, mut f) = folds(CODE);
        f.fold(&b, 5);
        b.set_cursor(b.line_start(5));
        b.insert_text("pub ");
        f.sync(&b);
        assert!(!f.any_hidden());
    }

    #[test]
    fn deleting_the_block_drops_its_fold() {
        let (mut b, mut f) = folds("a:\n  b\n  c\nd:\n  e\n");
        f.fold(&b, 0);
        let end = b.line_start(3);
        b.set_selections(crate::Selections::single(crate::Selection::new(0, end)));
        b.insert_text("");
        f.sync(&b);
        assert!(!f.any_hidden());
        assert!(!f.is_folded(0));
    }

    #[test]
    fn the_key_changes_only_when_the_hidden_lines_do() {
        let (b, mut f) = folds(CODE);
        let k0 = f.key();
        f.fold(&b, 0);
        let k1 = f.key();
        assert_ne!(k0, k1);
        assert!(!f.fold(&b, 0));
        assert_eq!(f.key(), k1);
        f.unfold_all();
        assert_ne!(f.key(), k1);
    }

    #[test]
    fn huge_files_do_not_fold() {
        let text = "x\n".repeat(FOLD_LINE_LIMIT + 5);
        assert!(regions(&Buffer::from_text(&text)).is_empty());
    }

    #[test]
    fn hidden_range_lookup_is_exact() {
        let (b, mut f) = folds(CODE);
        f.fold(&b, 0);
        assert_eq!(f.hidden_range_of(1), Some((1, 2)));
        assert_eq!(f.hidden_range_of(2), Some((1, 2)));
        assert_eq!(f.hidden_range_of(0), None);
        assert_eq!(f.hidden_range_of(3), None);
    }
}
