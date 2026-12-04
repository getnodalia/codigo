// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tidying what a model writes before it is shown as Markdown.
//!
//! Models often leave spaces inside the marks (`** Esto **`), which Markdown does not read as
//! bold, so the asterisks show. Some wrap the whole answer in a ```markdown fence, and some
//! send Windows line ends or runs of blank lines. Code blocks and inline code are left exactly
//! as written.

use regex::Regex;

fn emphasis() -> Option<&'static [Regex; 2]> {
    static CELL: std::sync::OnceLock<Option<[Regex; 2]>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| {
        Some([
            Regex::new(r"\*\*([ \t]*)([^*\n]+?)([ \t]*)\*\*").ok()?,
            Regex::new(r"__([ \t]*)([^_\n]+?)([ \t]*)__").ok()?,
        ])
    })
    .as_ref()
}

/// Remove the spaces just inside `**…**` and `__…__` marks, outside inline code.
fn tidy_line(line: &str) -> String {
    let Some(res) = emphasis() else {
        return line.to_owned();
    };
    line.split('`')
        .enumerate()
        .map(|(i, part)| {
            if i % 2 == 1 {
                return part.to_owned();
            }
            let mut text = part.to_owned();
            for (n, re) in res.iter().enumerate() {
                let mark = if n == 0 { "**" } else { "__" };
                text = re
                    .replace_all(&text, |c: &regex::Captures| {
                        let inner = c.get(2).map_or("", |m| m.as_str());
                        if inner.trim().is_empty() {
                            c.get(0).map_or("", |m| m.as_str()).to_owned()
                        } else {
                            format!("{mark}{inner}{mark}")
                        }
                    })
                    .into_owned();
            }
            text
        })
        .collect::<Vec<_>>()
        .join("`")
}

/// The answer's Markdown, ready to draw.
pub fn markdown(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut text = text.trim().to_owned();
    // A whole answer inside one ```markdown fence is the answer, not code.
    for fence in ["```markdown\n", "```md\n"] {
        if let Some(inner) = text
            .strip_prefix(fence)
            .and_then(|t| t.strip_suffix("```"))
            .filter(|t| !t.contains("```"))
        {
            text = inner.trim().to_owned();
            break;
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<usize> = None;
    let mut blanks = 0;
    for line in text.lines() {
        let ticks = line.trim_start().chars().take_while(|c| *c == '`').count();
        match fence {
            Some(open) if ticks >= open && line.trim().chars().all(|c| c == '`') => fence = None,
            None if ticks >= 3 => fence = Some(ticks),
            _ => {}
        }
        let in_code = fence.is_some() || ticks >= 3;
        if !in_code && line.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        if in_code {
            out.push_str(line);
        } else {
            out.push_str(&tidy_line(line));
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_inside_the_marks_are_removed() {
        assert_eq!(
            markdown("Es **Esto ** y ** aquello**."),
            "Es **Esto** y **aquello**."
        );
        assert_eq!(markdown("__ hola __"), "__hola__");
    }

    #[test]
    fn neighbouring_bold_spans_stay_apart() {
        assert_eq!(markdown("**a** y **b**"), "**a** y **b**");
    }

    #[test]
    fn code_is_left_alone() {
        let src = "Usa `** x **` aquí\n\n```rust\nlet a = ** b **;\n```";
        assert_eq!(markdown(src), src);
    }

    #[test]
    fn a_wrapping_fence_is_dropped() {
        assert_eq!(markdown("```markdown\n**Hola**\n```"), "**Hola**");
        let kept = "```markdown\na\n```\ntexto\n```rust\nb\n```";
        assert_eq!(markdown(kept), kept);
    }

    #[test]
    fn line_ends_and_blank_runs_are_tidied() {
        assert_eq!(markdown("a\r\n\r\n\r\n\r\nb"), "a\n\nb");
    }

    #[test]
    fn blank_lines_inside_code_stay() {
        let src = "```\na\n\n\n\nb\n```";
        assert_eq!(markdown(src), src);
    }
}
