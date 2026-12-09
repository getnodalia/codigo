// SPDX-License-Identifier: MIT OR Apache-2.0
//! Finding the code in a project a question is about, without an index to build or keep fresh:
//! the question's own words are looked for in the project's files and the best places are
//! returned as short excerpts. Used when the person writes `@codebase`.

use std::path::Path;

/// The word that asks for it.
pub const MENTION: &str = "@codebase";
/// Files read at most, and bytes read in all.
const MAX_FILES: usize = 3_000;
const MAX_READ: usize = 24 * 1024 * 1024;
/// A file larger than this is skipped: it is data, not code to read.
const MAX_FILE: u64 = 400 * 1024;
/// Excerpts returned at most, and the most bytes they add up to.
pub const MAX_EXCERPTS: usize = 8;
pub const MAX_TOTAL: usize = 28_000;
/// Lines around a hit that go along.
const AROUND: usize = 6;
/// The most lines of one excerpt.
const MAX_LINES: usize = 40;

/// A place in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Excerpt {
    pub path: String,
    /// 1-based first line.
    pub line: usize,
    pub text: String,
}

const STOP: &[&str] = &[
    "the", "and", "for", "that", "this", "with", "from", "what", "where", "which", "how", "does",
    "are", "was", "all", "any", "can", "you", "your", "about", "into", "when", "why", "who", "not",
    "use", "used", "uses", "get", "set", "find", "show", "explain", "code", "file", "files",
    "function", "project", "codebase", "work", "works", "los", "las", "una", "uno", "que", "con",
    "por", "para", "como", "donde", "cual", "cuales", "esto", "esta", "este", "del", "hay",
    "donde", "explica", "muestra", "busca", "código", "archivo", "archivos", "proyecto",
];

/// The words of a question worth looking for, lower case, each once, in order of appearance.
pub fn keywords(question: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in question.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let w = word.to_lowercase();
        if w.chars().count() < 3
            || STOP.contains(&w.as_str())
            || w.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if !out.contains(&w) {
            out.push(w);
        }
        if out.len() >= 10 {
            break;
        }
    }
    out
}

/// Whether the question asks to look through the project.
pub fn asked(question: &str) -> bool {
    question.to_lowercase().contains(MENTION)
}

/// How well a line matches: longer words count more.
fn line_score(lower: &str, words: &[String]) -> usize {
    words
        .iter()
        .filter(|w| lower.contains(w.as_str()))
        .map(|w| w.len().min(12))
        .sum()
}

/// The best places in `files` (paths relative to `root`) for `question`, best first.
pub fn search(root: &Path, files: &[String], question: &str) -> Vec<Excerpt> {
    let words = keywords(question);
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, Excerpt)> = Vec::new();
    let mut read = 0usize;
    for rel in files.iter().take(MAX_FILES) {
        if read > MAX_READ {
            break;
        }
        let path = root.join(rel);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_FILE {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        read += text.len();
        let name_bonus = {
            let lower = rel.to_lowercase();
            words.iter().filter(|w| lower.contains(w.as_str())).count() * 4
        };
        let lines: Vec<&str> = text.lines().collect();
        let scores: Vec<usize> = lines
            .iter()
            .map(|l| line_score(&l.to_lowercase(), &words))
            .collect();
        let Some((best, top)) = scores
            .iter()
            .enumerate()
            .max_by_key(|(i, s)| (**s, std::cmp::Reverse(*i)))
            .map(|(i, s)| (i, *s))
        else {
            continue;
        };
        if top == 0 && name_bonus == 0 {
            continue;
        }
        // A file that matches in many places is worth more than one lucky line.
        let total: usize = scores.iter().sum::<usize>().min(60);
        let score = top * 3 + total + name_bonus;
        let from = best.saturating_sub(AROUND);
        let to = (best + AROUND + 1).min(lines.len()).min(from + MAX_LINES);
        let body = lines.get(from..to).unwrap_or_default().join("\n");
        scored.push((
            score,
            Excerpt {
                path: rel.clone(),
                line: from + 1,
                text: body,
            },
        ));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.path.cmp(&b.1.path)));
    let mut out = Vec::new();
    let mut size = 0usize;
    for (_, e) in scored.into_iter().take(MAX_EXCERPTS) {
        if size + e.text.len() > MAX_TOTAL && !out.is_empty() {
            break;
        }
        size += e.text.len();
        out.push(e);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn keywords_skip_the_filler_and_keep_identifiers() {
        let k = keywords("Where does the retry_backoff get used in @codebase? Explain the Parser");
        assert_eq!(k, ["retry_backoff", "parser"]);
        assert!(asked("how is @CodeBase wired"));
        assert!(!asked("how is it wired"));
    }

    #[test]
    fn the_best_files_come_first_with_the_lines_around_the_hit() {
        let d = tempfile::tempdir().expect("dir");
        let w = |name: &str, text: &str| {
            let p = d.path().join(name);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("dir");
            }
            fs::write(p, text).expect("write");
        };
        w(
            "src/net.rs",
            "fn a() {}\nfn retry_backoff(n: u32) -> u64 {\n    n as u64 * 2\n}\n",
        );
        w("src/other.rs", "fn unrelated() {}\n");
        w("docs/notes.md", "retry something once\n");
        w("big.bin", &"retry_backoff\n".repeat(60_000));
        let files: Vec<String> = [
            "src/net.rs",
            "src/other.rs",
            "docs/notes.md",
            "big.bin",
            "gone.rs",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let found = search(d.path(), &files, "how does retry_backoff work in @codebase");
        assert_eq!(found.first().map(|e| e.path.as_str()), Some("src/net.rs"));
        assert!(found[0].text.contains("fn retry_backoff"));
        assert_eq!(found[0].line, 1);
        assert!(found
            .iter()
            .all(|e| e.path != "big.bin" && e.path != "src/other.rs"));
        assert!(search(d.path(), &files, "the and for").is_empty());
    }
}
