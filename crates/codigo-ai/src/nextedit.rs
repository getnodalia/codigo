// SPDX-License-Identifier: MIT OR Apache-2.0
//! Predicting the next edit: after a change, where else in the file the same kind of change is
//! probably needed, as one replacement line.
//!
//! The answer is one line of the file, nothing larger, so it can be shown where it applies and
//! accepted with one key. Everything here is plain text in and out: the person's file is only
//! changed when they accept.

use crate::{chat, Config, Message, Result};

/// The most lines a change may span to be worth predicting from.
pub const MAX_CHANGE_LINES: usize = 12;
/// The most characters of the file that go along.
pub const MAX_FILE_CHARS: usize = 14_000;
/// The longest replacement line accepted.
pub const MAX_LINE_CHARS: usize = 400;
/// The most tokens an answer may cost.
pub const MAX_TOKENS: u32 = 200;

const SYSTEM: &str = "You predict the next edit in a code editor. You are shown the file with \
numbered lines and the change the person just made. If the same kind of change is clearly needed \
on exactly one other line of the file (a renamed identifier still used elsewhere, a changed \
signature whose call is not updated, a repeated pattern), reply with two lines: `LINE <number>` \
and then the complete new text of that line. Otherwise reply with only `NONE`. Never reply with \
more than one line of code, never explain, and never touch the lines that were just changed.";

/// What changed between two texts, by whole lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The first changed line, counting from zero.
    pub first_line: usize,
    /// The lines that were there before.
    pub before: Vec<String>,
    /// The lines that are there now.
    pub after: Vec<String>,
}

impl Change {
    /// Whether `line` (from zero) is one of the lines now in the change.
    pub fn covers(&self, line: usize) -> bool {
        line >= self.first_line && line < self.first_line + self.after.len().max(1)
    }
}

/// The one region of whole lines that differs between `old` and `new`: the lines before and after
/// it are the same. `None` when nothing changed or the region is longer than
/// [`MAX_CHANGE_LINES`] on either side.
pub fn changed_region(old: &str, new: &str) -> Option<Change> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(a.len().min(b.len()) - prefix)
        .take_while(|(x, y)| x == y)
        .count();
    let before = a.get(prefix..a.len() - suffix)?;
    let after = b.get(prefix..b.len() - suffix)?;
    if before.is_empty() && after.is_empty() {
        return None;
    }
    if before.len() > MAX_CHANGE_LINES || after.len() > MAX_CHANGE_LINES {
        return None;
    }
    Some(Change {
        first_line: prefix,
        before: before.iter().map(|s| (*s).to_owned()).collect(),
        after: after.iter().map(|s| (*s).to_owned()).collect(),
    })
}

/// The lines of `text` with their numbers (from one), the ones nearest `line` first kept when the
/// file is longer than `budget` characters.
pub fn numbered(text: &str, line: usize, budget: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let width = lines.len().to_string().len();
    let render = |i: usize| format!("{:>width$}| {}\n", i + 1, lines.get(i).unwrap_or(&""));
    let mut from = line.min(lines.len().saturating_sub(1));
    let mut to = from + 1;
    let mut used = lines.get(from).map_or(0, |l| l.len() + width + 3);
    // Grow the window one line at a time on the side that is shorter, until the budget is spent.
    loop {
        let up = from.checked_sub(1);
        let down = (to < lines.len()).then_some(to);
        let pick = match (up, down) {
            (Some(u), Some(d)) => {
                if line.saturating_sub(from) <= to.saturating_sub(line + 1) {
                    u
                } else {
                    d
                }
            }
            (Some(u), None) => u,
            (None, Some(d)) => d,
            (None, None) => break,
        };
        let cost = lines.get(pick).map_or(0, |l| l.len() + width + 3);
        if used + cost > budget {
            break;
        }
        used += cost;
        if pick < from {
            from = pick;
        } else {
            to = pick + 1;
        }
    }
    (from..to).map(render).collect()
}

/// What goes to the provider.
pub struct Request {
    pub file: String,
    pub language: String,
    pub change: Change,
    /// The file as it is now, numbered (see [`numbered`]).
    pub text: String,
}

fn block(lines: &[String]) -> String {
    if lines.is_empty() {
        return "(nothing)".to_owned();
    }
    lines.join("\n")
}

/// The question: the file, and the change just made to it.
pub fn prompt(request: &Request) -> String {
    format!(
        "File: {} ({})\n\nThe person just changed these lines (the first is line {}).\nBefore:\n{}\nAfter:\n{}\n\nThe file now:\n{}",
        request.file,
        request.language,
        request.change.first_line + 1,
        block(&request.change.before),
        block(&request.change.after),
        request.text,
    )
}

/// One predicted replacement: line `line` (from zero) becomes `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub line: usize,
    pub text: String,
}

/// Read an answer against the file's current `lines` and the `change` it follows. Anything that
/// is not exactly one acceptable replacement line is `None`.
pub fn parse(reply: &str, lines: &[&str], change: &Change) -> Option<Edit> {
    let mut rows = reply
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim_start().starts_with("```") && !l.trim().is_empty());
    let head = rows.next()?.trim();
    let number = head
        .strip_prefix("LINE")
        .or_else(|| head.strip_prefix("Line"))?
        .trim()
        .trim_end_matches(':')
        .trim();
    let line = number.parse::<usize>().ok()?.checked_sub(1)?;
    let text = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    // A model may repeat the number gutter it was shown.
    let text = text
        .split_once("| ")
        .filter(|(n, _)| n.trim().parse::<usize>().ok() == Some(line + 1))
        .map_or(text, |(_, rest)| rest);
    let old = lines.get(line)?;
    if change.covers(line)
        || text.trim().is_empty()
        || text == *old
        || text.chars().count() > MAX_LINE_CHARS
        || text.trim() == old.trim()
    {
        return None;
    }
    Some(Edit {
        line,
        text: text.to_owned(),
    })
}

/// Ask the provider and wait. `None` means no other line needs the same change.
pub fn suggest(
    config: &Config,
    key: Option<&str>,
    request: &Request,
    lines: &[&str],
) -> Result<Option<Edit>> {
    let messages = [Message::user(prompt(request))];
    let reply = match chat::complete_short(config, key, SYSTEM, &messages, MAX_TOKENS) {
        Ok(r) => r,
        Err(crate::Error::Unexpected(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(parse(&reply, lines, &request.change))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_is_the_lines_between_the_same_head_and_tail() {
        let c = changed_region("a\nb\nc\nd\n", "a\nB\nB2\nc\nd\n").unwrap();
        assert_eq!(c.first_line, 1);
        assert_eq!(c.before, ["b"]);
        assert_eq!(c.after, ["B", "B2"]);
        assert!(c.covers(1) && c.covers(2) && !c.covers(3) && !c.covers(0));
    }

    #[test]
    fn region_handles_pure_insertions_deletions_and_no_change() {
        let ins = changed_region("a\nc\n", "a\nb\nc\n").unwrap();
        assert_eq!(
            (ins.first_line, ins.before.len(), ins.after.len()),
            (1, 0, 1)
        );
        let del = changed_region("a\nb\nc\n", "a\nc\n").unwrap();
        assert_eq!(
            (del.first_line, del.before.len(), del.after.len()),
            (1, 1, 0)
        );
        assert!(del.covers(1));
        assert_eq!(changed_region("a\nb\n", "a\nb\n"), None);
        assert_eq!(changed_region("", ""), None);
        // Repeated lines do not make the head and tail overlap.
        let rep = changed_region("x\nx\n", "x\nx\nx\n").unwrap();
        assert_eq!((rep.before.len(), rep.after.len()), (0, 1));
    }

    #[test]
    fn region_gives_up_on_large_changes() {
        let big: String = (0..40).map(|i| format!("{i}\n")).collect();
        assert_eq!(changed_region("a\n", &big), None);
    }

    #[test]
    fn numbered_keeps_the_lines_nearest_the_change() {
        let text: String = (1..=100).map(|i| format!("line {i}\n")).collect();
        let n = numbered(&text, 50, 200);
        assert!(n.contains("| line 51\n"));
        assert!(n.len() <= 200 + 16);
        assert!(!n.contains("line 1\n") && !n.contains("line 100\n"));
        assert_eq!(numbered("", 0, 100), "");
        let all = numbered("a\nb\n", 1, 1_000);
        assert_eq!(all, "1| a\n2| b\n");
    }

    fn change() -> Change {
        Change {
            first_line: 1,
            before: vec!["old".into()],
            after: vec!["new".into()],
        }
    }

    #[test]
    fn parse_takes_one_replacement_line() {
        let lines = ["fn a() {}", "new", "call(old)", "end"];
        let e = parse("LINE 3\ncall(new)", &lines, &change()).unwrap();
        assert_eq!(
            e,
            Edit {
                line: 2,
                text: "call(new)".into()
            }
        );
        // A fence and the gutter the model saw are tolerated.
        let e = parse("```\nLINE 3\n3| call(new)\n```", &lines, &change()).unwrap();
        assert_eq!(e.text, "call(new)");
    }

    #[test]
    fn parse_refuses_everything_else() {
        let lines = ["fn a() {}", "new", "call(old)", "end"];
        let c = change();
        assert_eq!(parse("NONE", &lines, &c), None);
        assert_eq!(parse("", &lines, &c), None);
        // The changed line itself, out of range, line zero, not a number.
        assert_eq!(parse("LINE 2\nnewer", &lines, &c), None);
        assert_eq!(parse("LINE 9\nx", &lines, &c), None);
        assert_eq!(parse("LINE 0\nx", &lines, &c), None);
        assert_eq!(parse("LINE x\nx", &lines, &c), None);
        // More than one line, an unchanged line, a blank one, an enormous one.
        assert_eq!(parse("LINE 3\na\nb", &lines, &c), None);
        assert_eq!(parse("LINE 3\ncall(old)", &lines, &c), None);
        assert_eq!(parse("LINE 3\n    call(old)  ", &lines, &c), None);
        assert_eq!(parse("LINE 3\n   ", &lines, &c), None);
        let long = format!("LINE 3\n{}", "x".repeat(MAX_LINE_CHARS + 1));
        assert_eq!(parse(&long, &lines, &c), None);
    }

    #[test]
    fn prompt_shows_the_change_and_the_numbered_file() {
        let r = Request {
            file: "a.rs".into(),
            language: "rust".into(),
            change: change(),
            text: "1| x\n".into(),
        };
        let p = prompt(&r);
        assert!(
            p.contains("first is line 2")
                && p.contains("Before:\nold")
                && p.contains("After:\nnew")
        );
        assert!(p.ends_with("1| x\n"));
    }
}
