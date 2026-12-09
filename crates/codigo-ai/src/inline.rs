// SPDX-License-Identifier: MIT OR Apache-2.0
//! Completions that appear as grey text after the caret.
//!
//! The model is asked to fill the gap between the text before the caret and the text after it,
//! and the answer is cleaned until it is only what would be typed: no fences, no repeated start of
//! the line, no repeated end of the line.

use crate::{chat, prompts, Config, Message, Result};

/// The most text before the caret that is sent.
pub const MAX_BEFORE: usize = 6_000;
/// The most text after the caret that is sent.
pub const MAX_AFTER: usize = 2_000;
/// The most that other files add to a request.
pub const MAX_RELATED: usize = 4_000;
/// The longest suggestion kept, in lines.
pub const MAX_LINES: usize = 30;
/// The longest suggestion kept, in bytes.
pub const MAX_BYTES: usize = 2_000;
/// The most tokens a suggestion may cost.
pub const MAX_TOKENS: u32 = 400;

const SYSTEM: &str = "You complete code inside an editor. You are given the text before the \
caret and the text after it. Reply with only the code that belongs at the caret, exactly as it \
would be typed: no explanation, no Markdown fences, and nothing from before or after the caret \
repeated. Match the file's style and indentation. Prefer finishing the current line or block to \
inventing new work, and stop at a natural end. If nothing sensible belongs there, reply with \
nothing at all.";

/// What is asked about: the file, and the text on each side of the caret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Request {
    pub file: String,
    pub language: String,
    pub before: String,
    pub after: String,
    /// Names and starts of other open files, for what the code refers to.
    pub related: Vec<(String, String)>,
}

/// The last `max` bytes of `text`, starting on a line when it has to be cut.
fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut from = text.len() - max;
    while from < text.len() && !text.is_char_boundary(from) {
        from += 1;
    }
    let cut = text.get(from..).unwrap_or("");
    match cut.find('\n') {
        Some(i) => cut.get(i + 1..).unwrap_or(cut),
        None => cut,
    }
}

/// The question, as one message.
pub fn prompt(request: &Request) -> String {
    let mut out = String::new();
    let mut budget = MAX_RELATED;
    for (name, text) in &request.related {
        if budget == 0 {
            break;
        }
        let part = prompts::clip(text, budget.min(1_200));
        budget = budget.saturating_sub(part.len());
        out.push_str(&format!("Other open file {name}:\n{part}\n\n"));
    }
    out.push_str(&format!(
        "File: {} ({})\n<before>\n{}</before>\n<after>\n{}</after>\n\nWrite what goes at the caret.",
        request.file,
        request.language,
        tail(&request.before, MAX_BEFORE),
        prompts::clip(&request.after, MAX_AFTER),
    ));
    out
}

/// Whether there is anything worth asking about: a file with nothing before the caret gives the
/// model nothing to continue.
pub fn worth_asking(request: &Request) -> bool {
    !request.before.trim().is_empty()
}

/// The reply turned into what would be typed at the caret, or `None` when nothing is left.
pub fn clean(reply: &str, before: &str, after: &str) -> Option<String> {
    let mut text = reply.trim_end().to_owned();
    // A model that wraps its answer in a fence gives the code inside it.
    if text.trim_start().starts_with("```") {
        text = prompts::first_code_block(&text)?;
    }
    // Tags a model copies from the prompt.
    for tag in ["<before>", "</before>", "<after>", "</after>"] {
        text = text.replace(tag, "");
    }
    // Models start with the line as it is so far; keep only what is new.
    let line_start = before.rsplit('\n').next().unwrap_or("");
    if !line_start.is_empty() && line_start.trim().is_empty() {
        // The caret is already indented: the first line must not indent again.
        let have = line_start.chars().count();
        let indent = text
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .count()
            .min(have);
        text = text.chars().skip(indent).collect();
    } else if !line_start.trim().is_empty() {
        if let Some(rest) = text.strip_prefix(line_start) {
            text = rest.to_owned();
        } else if let Some(rest) = text.trim_start().strip_prefix(line_start.trim_start()) {
            text = rest.to_owned();
        }
    }
    // The first line of what follows the caret is already there.
    let after_line = after.split('\n').next().unwrap_or("").trim_end();
    if !after_line.trim().is_empty() {
        if let Some(stripped) = text.trim_end().strip_suffix(after_line) {
            text = stripped.to_owned();
        }
    }
    let text = trim_size(&drop_repeated_tail(&text, after));
    // A line the person has typed in full has nothing left to add.
    (!text.trim().is_empty()).then_some(text)
}

/// Models close the blocks they open even when the closing lines are already there: drop the
/// lines at the end of the suggestion that are the first lines of what follows the caret.
fn drop_repeated_tail(text: &str, after: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    let following: Vec<&str> = after
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let most = lines.len().min(following.len());
    for k in (1..=most).rev() {
        let tail = lines.get(lines.len() - k..).unwrap_or_default();
        let same = tail
            .iter()
            .zip(&following)
            .all(|(a, b)| a.trim() == *b && !a.trim().is_empty());
        if same {
            lines.truncate(lines.len() - k);
            break;
        }
    }
    lines.join("\n")
}

fn trim_size(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.truncate(MAX_LINES);
    let joined = lines.join("\n");
    let cut = prompts::clip(&joined, MAX_BYTES);
    cut.trim_end().to_owned()
}

/// Ask the provider and wait. `None` means it had nothing to add.
pub fn suggest(config: &Config, key: Option<&str>, request: &Request) -> Result<Option<String>> {
    let messages = [Message::user(prompt(request))];
    let reply = match chat::complete_short(config, key, SYSTEM, &messages, MAX_TOKENS) {
        Ok(r) => r,
        // An empty answer is the model saying there is nothing to add.
        Err(crate::Error::Unexpected(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(clean(&reply, &request.before, &request.after))
}

/// The part of `suggestion` up to the end of its first word, with the whitespace before it, for
/// accepting a suggestion one word at a time. A run of punctuation counts as a word.
pub fn first_word(suggestion: &str) -> &str {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let body = suggestion.trim_start();
    let lead = suggestion.len() - body.len();
    let Some(first) = body.chars().next() else {
        return suggestion;
    };
    let wordy = is_word(first);
    let len: usize = body
        .chars()
        .take_while(|c| !c.is_whitespace() && is_word(*c) == wordy)
        .map(char::len_utf8)
        .sum();
    suggestion.get(..lead + len).unwrap_or(suggestion)
}
