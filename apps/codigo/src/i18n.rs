// SPDX-License-Identifier: MIT OR Apache-2.0
//! Interface text in several languages.
//!
//! The source is written in English, through [`tr`]; every other language is a catalog in
//! `src/i18n/<code>.tsv` (`context<TAB>English<TAB>translation`, `{}` placeholders filled in order
//! by [`trf`]). Strings without a row are shown in English. Tests read every `tr("…")` in `src/`
//! and every command label and fail when one has no Spanish row, and check that each language
//! covers every string Spanish does, so a new string cannot ship untranslated.
//!
//! # Adding a language
//! 1. Add `xx.tsv` next to `es.tsv` (copy its header; translate from the *meaning* of the English
//!    text) and one row to [`LANGUAGES`] with the language's own name for itself.
//! 2. `cargo test -p codigo-app i18n` checks the catalog: parse, placeholders, coverage.
//!
//! The Preferences picker, the system-language match and the tests all read [`LANGUAGES`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// A language Código is translated into.
pub struct LangInfo {
    /// BCP 47 code in lower case: `de`, `pt-br`.
    pub code: &'static str,
    /// The language's own name for itself, as the picker shows it.
    pub name: &'static str,
    catalog: &'static str,
}

macro_rules! lang {
    ($code:literal, $name:literal) => {
        LangInfo {
            code: $code,
            name: $name,
            catalog: include_str!(concat!("i18n/", $code, ".tsv")),
        }
    };
}

/// English first (the source text, no catalog), then Spanish, then the rest by code.
pub const LANGUAGES: &[LangInfo] = &[
    LangInfo {
        code: "en",
        name: "English",
        catalog: "",
    },
    lang!("es", "Español"),
    lang!("ar", "العربية"),
    lang!("bg", "Български"),
    lang!("bs", "Bosanski"),
    lang!("cs", "Čeština"),
    lang!("da", "Dansk"),
    lang!("de", "Deutsch"),
    lang!("fi", "Suomi"),
    lang!("fr", "Français"),
    lang!("he", "עברית"),
    lang!("hu", "Magyar"),
    lang!("id", "Bahasa Indonesia"),
    lang!("it", "Italiano"),
    lang!("ja", "日本語"),
    lang!("ka", "ქართული"),
    lang!("ko", "한국어"),
    lang!("nb", "Norsk bokmål"),
    lang!("nl", "Nederlands"),
    lang!("pl", "Polski"),
    lang!("pt-br", "Português (Brasil)"),
    lang!("ro", "Română"),
    lang!("ru", "Русский"),
    lang!("sr", "Српски"),
    lang!("sv", "Svenska"),
    lang!("tr", "Türkçe"),
    lang!("uk", "Українська"),
    lang!("vi", "Tiếng Việt"),
    lang!("zh-hans", "简体中文"),
    lang!("zh-hant", "繁體中文"),
];

/// A position in [`LANGUAGES`]; only built from it, so always valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lang(usize);

impl Lang {
    pub const EN: Lang = Lang(0);
    pub const ES: Lang = Lang(1);

    pub fn info(self) -> &'static LangInfo {
        // `Lang` is only built from valid positions, so the first entry is never the fallback.
        LANGUAGES.get(self.0).unwrap_or(&LANGUAGES[0])
    }

    pub fn code(self) -> &'static str {
        self.info().code
    }

    /// The language with this exact code (`pt-br`), if Código has it.
    pub fn from_code(code: &str) -> Option<Lang> {
        let code = code.trim().to_ascii_lowercase().replace('_', "-");
        LANGUAGES.iter().position(|l| l.code == code).map(Lang)
    }

    /// The language a locale tag names (`de`, `de_AT.UTF-8`, `pt-PT`, `nn_NO`, `sr@latin`),
    /// by its language part: the regional variants Código does not have map to the nearest.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        let tag = tag.trim().to_ascii_lowercase().replace('_', "-");
        let tag = tag.split(['.', '@']).next().unwrap_or("");
        let language = tag.split('-').next().unwrap_or("");
        let code = match language {
            "zh" => chinese(tag),
            "iw" => "he",
            "in" => "id",
            "no" | "nn" => "nb",
            "pt" => "pt-br",
            other => other,
        };
        Lang::from_code(code)
    }

    /// The system language when Código has it, English otherwise. macOS and Windows keep the
    /// language in their own settings (an app opened from the Dock has no `LANG`), so ask them;
    /// Linux and the BSDs say it in the environment, `LANGUAGE` as a colon-separated list.
    pub fn system() -> Lang {
        system_tags()
            .iter()
            .find_map(|tag| Lang::from_tag(tag))
            .unwrap_or(Lang::EN)
    }

    /// The language a settings value names: a code such as `es`, or `auto` for the system's.
    pub fn from_setting(value: &str) -> Lang {
        Lang::from_code(value).unwrap_or_else(Lang::system)
    }
}

/// Which Chinese catalog a `zh` tag asks for: Traditional when it names that script or a
/// region that writes it, Simplified otherwise.
fn chinese(tag: &str) -> &'static str {
    let mut parts = tag.split('-').skip(1);
    if parts.any(|p| matches!(p, "hant" | "tw" | "hk" | "mo")) && !tag.contains("hans") {
        "zh-hant"
    } else {
        "zh-hans"
    }
}

fn system_tags() -> Vec<String> {
    let platform = || {
        sys_locale::get_locale()
            .filter(|tag| !tag.is_empty() && tag.len() <= 64)
            .into_iter()
            .collect::<Vec<_>>()
    };
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        return platform();
    }
    ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty())
        .map(|v| v.split(':').map(str::to_owned).collect())
        .unwrap_or_else(platform)
}

type Catalog = HashMap<&'static str, &'static str>;

/// Undoes the catalog escapes (`\n`, `\t`, `\\`). Rare, so the few strings that have one are
/// built once and kept for the life of the program.
fn unescape(text: &'static str) -> &'static str {
    if !text.contains('\\') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    Box::leak(out.into_boxed_str())
}

/// The `(English, translation)` rows of a catalog; comments, blank lines, rows with a context
/// and rows with an empty side are skipped.
fn rows(text: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    text.lines().filter_map(|line| {
        let mut cols = line.splitn(3, '\t');
        let (context, english, translation) = (cols.next()?, cols.next()?, cols.next()?);
        let skip = line.starts_with('#') || !context.is_empty();
        (!skip && !english.is_empty() && !translation.is_empty())
            .then(|| (unescape(english), unescape(translation)))
    })
}

static CATALOGS: [OnceLock<Catalog>; 32] = [const { OnceLock::new() }; 32];

/// A language's catalog, read the first time the language is used.
fn catalog(lang: Lang) -> Option<&'static Catalog> {
    let slot = CATALOGS.get(lang.0)?;
    Some(slot.get_or_init(|| rows(lang.info().catalog).collect()))
}

static CURRENT: AtomicUsize = AtomicUsize::new(Lang::ES.0);

pub fn set(lang: Lang) {
    CURRENT.store(lang.0, Ordering::Relaxed);
}

pub fn current() -> Lang {
    Lang(CURRENT.load(Ordering::Relaxed))
}

/// The text in the current language; English where the language has no row for it.
pub fn tr(english: &'static str) -> &'static str {
    let lang = current();
    if lang == Lang::EN {
        return english;
    }
    catalog(lang)
        .and_then(|c| c.get(english))
        .map_or(english, |tr| *tr)
}

/// [`tr`] with each `{}` replaced, in order, by `args`.
pub fn trf(english: &'static str, args: &[&str]) -> String {
    let mut out = String::new();
    let mut rest = tr(english);
    for arg in args {
        match rest.split_once("{}") {
            Some((before, after)) => {
                out.push_str(before);
                out.push_str(arg);
                rest = after;
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spanish(english: &str) -> bool {
        catalog(Lang::ES).is_some_and(|c| c.contains_key(english))
    }

    #[test]
    fn languages_fit_the_catalog_slots_and_are_unique() {
        assert!(LANGUAGES.len() <= CATALOGS.len());
        for (i, a) in LANGUAGES.iter().enumerate() {
            assert_eq!(a.code, a.code.to_ascii_lowercase(), "codes are lower case");
            assert!(
                LANGUAGES[i + 1..].iter().all(|b| b.code != a.code),
                "{} twice",
                a.code
            );
        }
    }

    #[test]
    fn catalogs_parse_fully_with_no_duplicates() {
        for l in LANGUAGES.iter().filter(|l| !l.catalog.is_empty()) {
            let lines = l
                .catalog
                .lines()
                .filter(|x| !x.starts_with('#') && !x.trim().is_empty())
                .count();
            let parsed = rows(l.catalog).count();
            let distinct = rows(l.catalog)
                .map(|(en, _)| en)
                .collect::<std::collections::HashSet<_>>()
                .len();
            assert_eq!(lines, parsed, "{}: a row does not parse", l.code);
            assert_eq!(parsed, distinct, "{}: a string is twice", l.code);
        }
    }

    #[test]
    fn placeholders_match_between_languages() {
        for l in LANGUAGES.iter().filter(|l| !l.catalog.is_empty()) {
            for (en, tr) in rows(l.catalog) {
                assert_eq!(
                    en.matches("{}").count(),
                    tr.matches("{}").count(),
                    "{}: {en}: placeholders differ",
                    l.code
                );
            }
        }
    }

    #[test]
    fn every_language_covers_every_string() {
        let spanish = catalog(Lang::ES).expect("Spanish catalog");
        for l in LANGUAGES.iter().filter(|l| !l.catalog.is_empty()) {
            let have: std::collections::HashSet<_> = rows(l.catalog).map(|(en, _)| en).collect();
            let mut missing: Vec<_> = spanish.keys().filter(|en| !have.contains(*en)).collect();
            missing.sort();
            assert!(
                missing.is_empty(),
                "{} lacks {} strings, such as {:?}",
                l.code,
                missing.len(),
                missing.first()
            );
        }
    }

    #[test]
    fn escapes_become_the_characters_they_name() {
        assert_eq!(unescape("a\\nb\\tc\\\\d"), "a\nb\tc\\d");
        assert_eq!(unescape("plain"), "plain");
    }

    #[test]
    fn trf_fills_placeholders_in_order() {
        set(Lang::EN);
        assert_eq!(trf("Line {}, column {}", &["3", "9"]), "Line 3, column 9");
        set(Lang::ES);
    }

    #[test]
    fn a_missing_row_falls_back_to_english() {
        set(Lang::from_code("de").expect("German"));
        assert_eq!(tr("A string no catalog has"), "A string no catalog has");
        set(Lang::ES);
    }

    #[test]
    fn locale_tags_name_a_language() {
        for (tag, code) in [
            ("es", "es"),
            ("es-ES", "es"),
            ("es_MX.UTF-8", "es"),
            ("ES", "es"),
            ("de_AT.UTF-8", "de"),
            ("pt-PT", "pt-br"),
            ("pt_BR", "pt-br"),
            ("nn_NO", "nb"),
            ("no", "nb"),
            ("sr@latin", "sr"),
            ("zh_CN.UTF-8", "zh-hans"),
            ("zh", "zh-hans"),
            ("zh-Hant", "zh-hant"),
            ("zh_TW", "zh-hant"),
            ("zh-HK", "zh-hant"),
            ("zh-Hans-HK", "zh-hans"),
            ("iw_IL", "he"),
            ("ja_JP.UTF-8", "ja"),
            ("en_US", "en"),
        ] {
            assert_eq!(Lang::from_tag(tag).map(Lang::code), Some(code), "{tag}");
        }
        for tag in ["eu", "est", "", "C", "POSIX", "xx"] {
            assert_eq!(Lang::from_tag(tag), None, "{tag}");
        }
    }

    #[test]
    fn settings_values_name_a_language_or_the_system() {
        assert_eq!(Lang::from_setting("fr").code(), "fr");
        assert_eq!(Lang::from_setting("PT-BR").code(), "pt-br");
        // `auto`, or a code a later version removed, follows the system rather than failing.
        assert!(LANGUAGES
            .iter()
            .any(|l| l.code == Lang::from_setting("auto").code()));
        assert!(LANGUAGES
            .iter()
            .any(|l| l.code == Lang::from_setting("tlh").code()));
    }

    #[test]
    fn every_quality_rule_has_spanish() {
        for rule in codigo_quality::RULES {
            for text in [rule.title, rule.advice] {
                assert!(spanish(text), "{}: {text}", rule.id);
            }
        }
    }

    #[test]
    fn every_command_and_category_has_spanish() {
        let mut missing: Vec<String> = codigo_engine::Cmd::ALL
            .iter()
            .filter(|c| !spanish(c.label()))
            .map(|c| format!("command {}: {}", c.id(), c.label()))
            .collect();
        for cat in [
            codigo_engine::Category::File,
            codigo_engine::Category::Edit,
            codigo_engine::Category::Selection,
            codigo_engine::Category::View,
            codigo_engine::Category::Go,
            codigo_engine::Category::Run,
            codigo_engine::Category::Git,
            codigo_engine::Category::GitHub,
            codigo_engine::Category::GitLab,
            codigo_engine::Category::Nodalia,
            codigo_engine::Category::Help,
        ] {
            if !spanish(cat.label()) {
                missing.push(format!("category: {}", cat.label()));
            }
        }
        assert!(
            missing.is_empty(),
            "without Spanish:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn every_interface_string_has_spanish() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = Vec::new();
        let mut stack = vec![src];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read src") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs")
                    || path.file_name().is_some_and(|n| n == "i18n.rs")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("read file");
                for marker in ["tr(", "trf("] {
                    for (at, _) in text.match_indices(marker) {
                        let before = text[..at].chars().next_back();
                        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                            continue;
                        }
                        let rest = text[at + marker.len()..].trim_start();
                        let Some(piece) = rest.strip_prefix('"') else {
                            continue;
                        };
                        let Some(end) = piece.find('"') else {
                            continue;
                        };
                        let english = &piece[..end];
                        if !spanish(english) {
                            missing.push(format!("{}: {english}", path.display()));
                        }
                    }
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "strings without Spanish:\n{}",
            missing.join("\n")
        );
    }
}
