// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reading and writing files: UTF-8 (with or without a byte order mark), UTF-16, and the legacy
//! code pages (Windows-1252, ISO-8859, Cyrillic, Japanese, Chinese, Korean…), the file's own line
//! ending kept, and binary files refused.

use encoding_rs::Encoding;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::CrLf => "CRLF",
        }
    }
}

/// A text encoding a file can be read and written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charset(&'static Encoding);

impl Default for Charset {
    fn default() -> Self {
        Charset::UTF8
    }
}

impl Charset {
    pub const UTF8: Charset = Charset(encoding_rs::UTF_8);
    pub const UTF16_LE: Charset = Charset(encoding_rs::UTF_16LE);
    pub const UTF16_BE: Charset = Charset(encoding_rs::UTF_16BE);
    pub const WINDOWS_1252: Charset = Charset(encoding_rs::WINDOWS_1252);

    /// The encodings offered in the pickers, most used first.
    pub const COMMON: [Charset; 16] = [
        Charset::UTF8,
        Charset::UTF16_LE,
        Charset::UTF16_BE,
        Charset::WINDOWS_1252,
        Charset(encoding_rs::ISO_8859_15),
        Charset(encoding_rs::ISO_8859_2),
        Charset(encoding_rs::WINDOWS_1250),
        Charset(encoding_rs::WINDOWS_1251),
        Charset(encoding_rs::KOI8_R),
        Charset(encoding_rs::WINDOWS_1253),
        Charset(encoding_rs::WINDOWS_1254),
        Charset(encoding_rs::SHIFT_JIS),
        Charset(encoding_rs::EUC_JP),
        Charset(encoding_rs::GBK),
        Charset(encoding_rs::BIG5),
        Charset(encoding_rs::EUC_KR),
    ];

    /// The name people know it by: `UTF-8`, `UTF-16 LE`, `Windows-1252`, `Shift_JIS`…
    pub fn label(self) -> &'static str {
        match self.0.name() {
            "UTF-16LE" => "UTF-16 LE",
            "UTF-16BE" => "UTF-16 BE",
            name => name,
        }
    }

    /// The encoding with this label (case and punctuation as the web writes them), if known.
    pub fn from_label(label: &str) -> Option<Charset> {
        Charset::COMMON
            .into_iter()
            .find(|c| c.label().eq_ignore_ascii_case(label.trim()))
            .or_else(|| Encoding::for_label(label.trim().as_bytes()).map(Charset))
    }

    pub fn is_utf8(self) -> bool {
        self == Charset::UTF8
    }

    fn is_utf16(self) -> bool {
        self == Charset::UTF16_LE || self == Charset::UTF16_BE
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// A NUL byte in the first 8 KiB: not text.
    Binary,
    /// Not valid UTF-8 (UTF-16 files, legacy code pages).
    NotUtf8,
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Binary => f.write_str("the file is binary"),
            DecodeError::NotUtf8 => f.write_str("the file is not UTF-8"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    /// The text with `\n` line endings. A file that mixes both kinds keeps its `\r\n` here, so
    /// saving it changes no line the person did not touch.
    pub text: String,
    /// How the lines end; for a mixed file, how new ones will.
    pub line_ending: LineEnding,
    /// Some lines end in `\r\n` and others in `\n`.
    pub mixed_endings: bool,
    pub bom: bool,
    /// The encoding the bytes were read as, and the one they are written back in.
    pub charset: Charset,
}

/// Decode a file. A byte order mark names the encoding; otherwise valid UTF-8 is UTF-8, and
/// anything else is read as `fallback` (Windows-1252, the code page of most old western text,
/// when none is given). Files with NUL bytes and no byte order mark are binary.
pub fn decode_with(bytes: &[u8], fallback: Option<Charset>) -> Result<Decoded, DecodeError> {
    let (charset, bom, body) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (Charset::UTF8, true, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        (Charset::UTF16_LE, true, rest)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        (Charset::UTF16_BE, true, rest)
    } else {
        if bytes.iter().take(8192).any(|b| *b == 0) {
            return Err(DecodeError::Binary);
        }
        if std::str::from_utf8(bytes).is_ok() {
            (Charset::UTF8, false, bytes)
        } else {
            let fallback = fallback.filter(|c| !c.is_utf8() && !c.is_utf16());
            (fallback.unwrap_or(Charset::WINDOWS_1252), false, bytes)
        }
    };
    Ok(finish(body, charset, bom))
}

/// [`decode_with`] without a preferred code page.
pub fn decode(bytes: &[u8]) -> Result<Decoded, DecodeError> {
    decode_with(bytes, None)
}

/// Decode a file as `charset`, as chosen by the person ("Reopen with encoding"). Bytes the
/// encoding cannot read become U+FFFD; a byte order mark that fits the encoding is dropped from
/// the text and kept for saving.
pub fn decode_as(bytes: &[u8], charset: Charset) -> Decoded {
    let (body, bom) = match (charset, bytes) {
        (c, [0xEF, 0xBB, 0xBF, rest @ ..]) if c.is_utf8() => (rest, true),
        (c, [0xFF, 0xFE, rest @ ..]) if c == Charset::UTF16_LE => (rest, true),
        (c, [0xFE, 0xFF, rest @ ..]) if c == Charset::UTF16_BE => (rest, true),
        _ => (bytes, false),
    };
    finish(body, charset, bom)
}

fn finish(body: &[u8], charset: Charset, bom: bool) -> Decoded {
    let (text, _) = charset.0.decode_without_bom_handling(body);
    let text = text.into_owned();
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf > 0 && lf == 0 {
        Decoded {
            text: text.replace("\r\n", "\n"),
            line_ending: LineEnding::CrLf,
            mixed_endings: false,
            bom,
            charset,
        }
    } else {
        Decoded {
            text,
            line_ending: LineEnding::Lf,
            mixed_endings: crlf > 0,
            bom,
            charset,
        }
    }
}

/// The bytes to write for a buffer's text as UTF-8.
pub fn encode(text: &str, line_ending: LineEnding, bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 3);
    if bom {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    match line_ending {
        LineEnding::Lf => out.extend_from_slice(text.as_bytes()),
        LineEnding::CrLf => out.extend_from_slice(with_crlf(text).as_bytes()),
    }
    out
}

/// Every line break as `\r\n`, also those that already are.
fn with_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// The text has a character the encoding cannot write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unmappable(pub char);

/// The bytes to write for a buffer's text in `charset`. Fails, writing nothing, when the text
/// has a character the encoding has no code for: a file is never saved with characters turned
/// into something else behind the person's back.
pub fn encode_as(
    text: &str,
    line_ending: LineEnding,
    bom: bool,
    charset: Charset,
) -> Result<Vec<u8>, Unmappable> {
    if charset.is_utf8() {
        return Ok(encode(text, line_ending, bom));
    }
    let owned;
    let text = match line_ending {
        LineEnding::Lf => text,
        LineEnding::CrLf => {
            owned = with_crlf(text);
            owned.as_str()
        }
    };
    if charset.is_utf16() {
        let big = charset == Charset::UTF16_BE;
        let mut out = Vec::with_capacity(text.len() * 2 + 2);
        if bom {
            out.extend_from_slice(if big { &[0xFE, 0xFF] } else { &[0xFF, 0xFE] });
        }
        for unit in text.encode_utf16() {
            let bytes = if big {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            };
            out.extend_from_slice(&bytes);
        }
        return Ok(out);
    }
    let (bytes, _, had_unmappable) = charset.0.encode(text);
    if had_unmappable {
        // Find which character, so the message can name it.
        let bad = text
            .chars()
            .find(|c| {
                let mut one = [0u8; 4];
                charset.0.encode(c.encode_utf8(&mut one)).2
            })
            .unwrap_or('\u{FFFD}');
        return Err(Unmappable(bad));
    }
    Ok(bytes.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_is_kept_for_saving_and_not_in_the_text() {
        let d = decode(b"a\r\nb\r\nc").unwrap();
        assert_eq!(d.text, "a\nb\nc");
        assert_eq!(d.line_ending, LineEnding::CrLf);
        assert_eq!(encode(&d.text, d.line_ending, d.bom), b"a\r\nb\r\nc");
    }

    #[test]
    fn a_file_with_both_line_endings_keeps_each_one() {
        for bytes in [
            &b"a\nb\nc\r\n"[..],
            b"a\r\nb\r\nc\nd\r\n",
            b"\r\n\n",
            b"a\rb\r\nc\n",
        ] {
            let d = decode(bytes).unwrap();
            assert!(d.mixed_endings);
            assert_eq!(encode(&d.text, d.line_ending, d.bom), bytes);
        }
        assert!(!decode(b"a\r\nb\r\n").unwrap().mixed_endings);
        assert!(!decode(b"a\nb\n").unwrap().mixed_endings);
    }

    #[test]
    fn crlf_is_never_doubled() {
        let mixed = "a\r\nb\nc\r\n";
        assert_eq!(encode(mixed, LineEnding::CrLf, false), b"a\r\nb\r\nc\r\n");
        let latin = encode_as(mixed, LineEnding::CrLf, false, Charset::WINDOWS_1252);
        assert_eq!(latin.unwrap(), b"a\r\nb\r\nc\r\n");
    }

    #[test]
    fn the_byte_order_mark_round_trips() {
        let d = decode(b"\xEF\xBB\xBFhi").unwrap();
        assert!(d.bom);
        assert_eq!(d.text, "hi");
        assert_eq!(encode("hi", LineEnding::Lf, true), b"\xEF\xBB\xBFhi");
    }

    #[test]
    fn binary_files_are_refused() {
        assert_eq!(decode(b"ab\0cd"), Err(DecodeError::Binary));
        assert!(decode(b"").is_ok());
    }

    #[test]
    fn a_file_that_is_not_utf8_is_read_as_windows_1252_and_written_back_the_same() {
        let bytes = b"caf\xe9 \x80 5";
        let d = decode(bytes).unwrap();
        assert_eq!(d.charset, Charset::WINDOWS_1252);
        assert_eq!(d.text, "café € 5");
        assert_eq!(
            encode_as(&d.text, d.line_ending, d.bom, d.charset).unwrap(),
            bytes
        );
    }

    #[test]
    fn the_code_page_that_was_in_use_is_preferred_to_the_default() {
        let sjis = Charset::from_label("Shift_JIS").unwrap();
        let bytes = encode_as("日本語", LineEnding::Lf, false, sjis).unwrap();
        assert_ne!(bytes, "日本語".as_bytes());
        let d = decode_with(&bytes, Some(sjis)).unwrap();
        assert_eq!((d.text.as_str(), d.charset), ("日本語", sjis));
        // Valid UTF-8 is UTF-8 whatever was preferred.
        assert_eq!(
            decode_with("é".as_bytes(), Some(sjis)).unwrap().charset,
            Charset::UTF8
        );
    }

    #[test]
    fn utf16_files_are_found_by_their_mark_and_round_trip_with_it() {
        for (charset, mark) in [
            (Charset::UTF16_LE, [0xFF, 0xFE]),
            (Charset::UTF16_BE, [0xFE, 0xFF]),
        ] {
            let bytes = encode_as("a\nhé😀", LineEnding::CrLf, true, charset).unwrap();
            assert_eq!(&bytes[..2], &mark);
            let d = decode(&bytes).unwrap();
            assert_eq!(d.charset, charset);
            assert!(d.bom);
            assert_eq!(d.text, "a\nhé😀");
            assert_eq!(d.line_ending, LineEnding::CrLf);
            assert_eq!(
                encode_as(&d.text, d.line_ending, d.bom, d.charset).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn reopening_as_another_encoding_reads_the_same_bytes_differently() {
        let d = decode_as(b"caf\xc3\xa9", Charset::WINDOWS_1252);
        assert_eq!(d.text, "cafÃ©");
        let d = decode_as(b"\xFF\xFEh\0i\0", Charset::UTF16_LE);
        assert_eq!((d.text.as_str(), d.bom), ("hi", true));
    }

    #[test]
    fn a_character_the_encoding_lacks_stops_the_save() {
        assert_eq!(
            encode_as(
                "ok €",
                LineEnding::Lf,
                false,
                Charset::from_label("ISO-8859-2").unwrap()
            ),
            Err(Unmappable('€'))
        );
        assert!(encode_as("café", LineEnding::Lf, false, Charset::WINDOWS_1252).is_ok());
    }

    #[test]
    fn labels_are_the_names_people_know() {
        assert_eq!(Charset::UTF16_LE.label(), "UTF-16 LE");
        assert_eq!(Charset::from_label("utf-16 le"), Some(Charset::UTF16_LE));
        assert_eq!(Charset::from_label("latin1"), Some(Charset::WINDOWS_1252));
        assert_eq!(Charset::from_label("nonsense"), None);
        for c in Charset::COMMON {
            assert_eq!(Charset::from_label(c.label()), Some(c));
        }
    }
}
