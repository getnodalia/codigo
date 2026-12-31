// SPDX-License-Identifier: MIT OR Apache-2.0
//! Emoji written with more than one character: flags, skin tones, families, `❤️`, `1️⃣`.
//!
//! Each is one picture two columns wide. Adding up the widths of its characters gives another
//! number, so whatever measures a line asks here first.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// U+FE0F, which asks for the colour picture of a character that is also plain text.
const PICTURE: char = '\u{FE0F}';
const JOINER: char = '\u{200D}';

/// One of the two letters that spell a flag.
pub fn is_flag_letter(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

/// One of the five skin tones that follow a hand or a person.
pub fn is_skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

fn joins(c: char) -> bool {
    c == PICTURE || c == JOINER || is_flag_letter(c) || is_skin_tone(c)
}

fn is_sequence(cluster: &str) -> bool {
    let mut chars = cluster.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    // The joiner also shapes Arabic and Indic letters; those are not pictures.
    chars.any(|c| joins(c) && (c != JOINER || first >= '\u{2190}')) && cluster.width() == 2
}

/// The emoji of `line` that take more than one character, as character ranges, in order.
pub fn emoji_sequences(line: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if line.is_ascii() || !line.chars().any(joins) {
        return out;
    }
    let mut at = 0;
    for cluster in line.graphemes(true) {
        let end = at + cluster.chars().count();
        if end > at + 1 && is_sequence(cluster) {
            out.push((at, end));
        }
        at = end;
    }
    out
}

/// Columns of the character `i` when it belongs to one of the `sequences`: two for the first
/// character, none for the others. Ask for growing `i`; `next` remembers the place.
pub fn sequence_width(sequences: &[(usize, usize)], next: &mut usize, i: usize) -> Option<usize> {
    while sequences.get(*next).is_some_and(|s| s.1 <= i) {
        *next += 1;
    }
    let (start, _) = sequences.get(*next).filter(|s| s.0 <= i)?;
    Some(if *start == i { 2 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_kind_of_sequence_and_leaves_text_alone() {
        for one in ["🇪🇸", "❤️", "⚠️", "👍🏽", "👩‍💻", "❤️‍🔥", "1️⃣", "👨‍👩‍👧", "🏳️‍🌈"]
        {
            let n = one.chars().count();
            let line = format!("a{one}b");
            assert_eq!(emoji_sequences(&line), vec![(1, 1 + n)], "{one}");
        }
        // two flags in a row are two pictures
        assert_eq!(emoji_sequences("🇪🇸🇫🇷"), vec![(0, 2), (2, 4)]);
        for text in [
            "",
            "abc",
            "é",
            "e\u{301}",
            "日本",
            "❤",
            "🚀",
            "🇪",
            "می‌خواهم",
            "ക്\u{200D}",
        ] {
            assert_eq!(emoji_sequences(text), vec![], "{text}");
        }
    }

    #[test]
    fn a_sequence_is_two_columns_on_its_first_character() {
        let line = "a👍🏽b🇪🇸";
        let sequences = emoji_sequences(line);
        let mut next = 0;
        let widths: Vec<_> = (0..line.chars().count())
            .map(|i| sequence_width(&sequences, &mut next, i))
            .collect();
        assert_eq!(widths, [None, Some(2), Some(0), None, Some(2), Some(0)]);
    }
}
