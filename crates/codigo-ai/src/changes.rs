// SPDX-License-Identifier: MIT OR Apache-2.0
//! Asking about a set of changes: a commit message for what is staged, and a review of a diff.

use crate::{chat, prompts, Config, Message, Result};

/// The most of a diff that goes along.
pub const MAX_DIFF: usize = 60_000;
/// The most tokens a commit message may cost.
pub const MAX_TOKENS: u32 = 400;

const COMMIT_SYSTEM: &str = "You write git commit messages. Reply with only the message: a \
subject line of at most 72 characters in the imperative mood, then, when the change deserves \
it, a blank line and a short body saying why. Follow the style of the recent commit subjects you \
are shown (prefixes such as feat: or fix:, capitalisation, language). No Markdown fences, no \
quotes, no explanation, and nothing the diff does not show.";

/// The question for a commit message: what is staged, how recent subjects read, and what the
/// person already wrote, if anything.
pub fn commit_prompt(diff: &str, recent: &[String], draft: &str) -> String {
    let mut out = String::new();
    if !recent.is_empty() {
        out.push_str("Recent commit subjects, newest first:\n");
        for s in recent.iter().take(12) {
            out.push_str(s);
            out.push('\n');
        }
        out.push('\n');
    }
    if !draft.trim().is_empty() {
        out.push_str(&format!(
            "The person started a message; keep its intent and improve it:\n{}\n\n",
            prompts::clip(draft.trim(), 1_000)
        ));
    }
    out.push_str("The staged changes:\n");
    out.push_str(&prompts::fenced("diff", prompts::clip(diff, MAX_DIFF)));
    out
}

/// The reply as the message to commit: no fences, quotes or label, and not endless.
pub fn clean_commit(reply: &str) -> Option<String> {
    let mut text = reply.trim().to_owned();
    if text.starts_with("```") {
        text = prompts::first_code_block(&text)?;
    }
    let text = text.trim();
    let text = ["Commit message:", "commit message:"]
        .iter()
        .find_map(|p| text.strip_prefix(p))
        .unwrap_or(text)
        .trim();
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text)
        .trim();
    let text = prompts::clip(text, 4_000).trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Ask for a commit message and wait.
pub fn commit_message(
    config: &Config,
    key: Option<&str>,
    diff: &str,
    recent: &[String],
    draft: &str,
) -> Result<String> {
    let messages = [Message::user(commit_prompt(diff, recent, draft))];
    let reply = chat::complete_short(config, key, COMMIT_SYSTEM, &messages, MAX_TOKENS)?;
    clean_commit(&reply).ok_or_else(|| crate::Error::Unexpected("the message was empty".into()))
}

/// The question for a review of `diff`; `what` says which changes they are.
pub fn review_prompt(what: &str, diff: &str) -> String {
    format!(
        "Review {what} the way a careful senior engineer would, before it is merged. Look for \
bugs and edge cases, security problems, error handling that can fail silently or crash, missing \
tests, and names or structure that will confuse the next reader. List the real problems first, \
each with the file, the line and a concrete fix, most serious first; then, briefly, anything \
minor. If it looks good, say so and say what you checked. Do not change any files: this is only \
a review.\n\n{}",
        prompts::fenced("diff", prompts::clip(diff, MAX_DIFF))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_loses_its_wrapping() {
        assert_eq!(
            clean_commit("```\nfeat: add inline suggestions\n\nWhy.\n```").as_deref(),
            Some("feat: add inline suggestions\n\nWhy.")
        );
        assert_eq!(
            clean_commit("Commit message: \"fix: stop a crash\"").as_deref(),
            Some("fix: stop a crash")
        );
        assert_eq!(clean_commit("   "), None);
    }

    #[test]
    fn the_prompt_carries_the_style_the_draft_and_the_diff() {
        let p = commit_prompt(
            "+let a = 1;",
            &["feat: one".into(), "fix: two".into()],
            "wip stuff",
        );
        assert!(p.contains("feat: one") && p.contains("wip stuff") && p.contains("+let a = 1;"));
        let big = "x".repeat(MAX_DIFF * 2);
        assert!(commit_prompt(&big, &[], "").len() < MAX_DIFF + 500);
        assert!(review_prompt("the staged changes", "+a").contains("Do not change any files"));
    }
}
