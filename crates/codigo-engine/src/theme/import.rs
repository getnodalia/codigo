// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reading a colour theme written for VS Code (`.json`, with comments and trailing commas).
//!
//! The theme's editor colours and the TextMate scopes in its `tokenColors` are mapped onto
//! Código's slots. Slots the theme does not mention are derived from the ones it does, the same
//! way the built-in presets derive theirs, so the result is always a whole theme.

use std::collections::BTreeMap;

use codigo_syntax::Scope;

use super::{Colors, Preset, Rgb, Slot};

/// A theme read from a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub name: String,
    /// Whether the theme is dark, from its `type` or, without one, from its background.
    pub dark: bool,
    /// Every slot of the editor, as `settings.json` keys and `#rrggbb` values.
    pub overrides: BTreeMap<String, String>,
}

/// Themes bigger than this are not themes.
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// Read `text` as a VS Code theme.
pub fn import_vscode(text: &str) -> Result<Imported, String> {
    if text.len() > MAX_BYTES {
        return Err("The file is too big to be a theme.".to_owned());
    }
    let clean = strip_jsonc(text);
    let value: serde_json::Value =
        serde_json::from_str(&clean).map_err(|e| format!("Not a theme file: {e}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| "Not a theme file: expected an object.".to_owned())?;
    let colors = root.get("colors").and_then(|c| c.as_object());
    let rules = token_rules(root);
    if colors.is_none() && rules.is_empty() {
        return Err("The file has no colours or token colours.".to_owned());
    }
    let dark_type = root.get("type").and_then(|t| t.as_str()).map(|t| {
        let t = t.to_ascii_lowercase();
        !(t == "light" || t == "hc-light")
    });

    let editor_bg = colors
        .and_then(|c| color_of(c.get("editor.background")?, None))
        .or_else(|| {
            rule_color(&rules, &[""])
                .map(|_| Rgb(0, 0, 0))
                .filter(|_| false)
        });
    let dark = dark_type
        .unwrap_or_else(|| editor_bg.is_none_or(|bg| bg.contrast(Rgb(255, 255, 255)) > 4.0));
    let bg = editor_bg.unwrap_or(if dark {
        Rgb(30, 30, 30)
    } else {
        Rgb(255, 255, 255)
    });
    let editor = |key: &str| colors.and_then(|c| color_of(c.get(key)?, Some(bg)));
    let fg = editor("editor.foreground")
        .or_else(|| rule_color(&rules, &[""]))
        .unwrap_or(if dark {
            Rgb(212, 212, 212)
        } else {
            Rgb(36, 36, 36)
        });
    let pick = |scopes: &[&str], fallback: Rgb| rule_color(&rules, scopes).unwrap_or(fallback);

    let base = if dark {
        (0xc586c0, 0xce9178, 0xb5cea8, 0xdcdcaa, 0x4ec9b0, 0x6a9955)
    } else {
        (0xaf00db, 0xa31515, 0x098658, 0x795e26, 0x267f99, 0x008000)
    };
    let c = Rgb::from_u24;
    let comment = pick(&["comment"], c(base.5));
    let preset = Preset {
        id: "imported",
        name: "Imported",
        dark,
        background: 0,
        text: 0,
        comment: 0,
        selection: 0,
        cursor: 0,
        active_line: 0,
        keyword: 0,
        string: 0,
        number: 0,
        function: 0,
        ty: 0,
        accent: 0,
    };
    // Derive every slot from the main colours, then lay the theme's own on top.
    let mut out: Colors = Preset {
        background: pack(bg),
        text: pack(fg),
        comment: pack(comment),
        selection: pack(
            editor("editor.selectionBackground")
                .unwrap_or_else(|| bg.mix(pick(&["keyword"], c(base.0)), 0.3)),
        ),
        cursor: pack(editor("editorCursor.foreground").unwrap_or(fg)),
        active_line: pack(
            editor("editor.lineHighlightBackground")
                .unwrap_or_else(|| bg.mix(fg, if dark { 0.06 } else { 0.05 })),
        ),
        keyword: pack(pick(&["keyword", "storage"], c(base.0))),
        string: pack(pick(&["string"], c(base.1))),
        number: pack(pick(&["constant.numeric", "constant"], c(base.2))),
        function: pack(pick(
            &["entity.name.function", "support.function"],
            c(base.3),
        )),
        ty: pack(pick(
            &[
                "entity.name.type",
                "entity.name.class",
                "support.class",
                "support.type",
            ],
            c(base.4),
        )),
        accent: pack(pick(
            &[
                "entity.name.function.macro",
                "meta.preprocessor",
                "entity.name.tag",
            ],
            c(base.3),
        )),
        ..preset
    }
    .colors();
    if let Some(n) = editor("editorLineNumber.foreground") {
        out.set(Slot::LineNumbers, n);
    }
    for scope in Scope::ALL {
        if let Some(found) = rule_color(&rules, candidates(scope)) {
            out.set(Slot::Syntax(scope), found);
        }
    }
    let overrides = Slot::all()
        .map(|slot| (slot.key(), out.get(slot).hex()))
        .collect();
    let name = root
        .get("name")
        .and_then(|n| n.as_str())
        .map(|n| n.chars().take(60).collect::<String>())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "Imported theme".to_owned());
    Ok(Imported {
        name,
        dark,
        overrides,
    })
}

fn pack(c: Rgb) -> u32 {
    (u32::from(c.0) << 16) | (u32::from(c.1) << 8) | u32::from(c.2)
}

/// A colour written `#rgb`, `#rrggbb` or `#rrggbbaa`; one with transparency is laid over `under`.
fn color_of(value: &serde_json::Value, under: Option<Rgb>) -> Option<Rgb> {
    let text = value.as_str()?.trim();
    let digits = text.strip_prefix('#')?;
    if !digits.is_ascii() {
        return None;
    }
    match digits.len() {
        3 | 6 => Rgb::parse(digits),
        8 | 4 => {
            let full: String = if digits.len() == 4 {
                digits.chars().flat_map(|c| [c, c]).collect()
            } else {
                digits.to_owned()
            };
            let base = Rgb::parse(&full[..6])?;
            let alpha = f32::from(u8::from_str_radix(&full[6..8], 16).ok()?) / 255.0;
            Some(under.unwrap_or(base).mix(base, alpha))
        }
        _ => None,
    }
}

/// One `tokenColors` entry's foreground, with the scopes it applies to.
struct Rule {
    scope: String,
    color: Rgb,
}

fn token_rules(root: &serde_json::Map<String, serde_json::Value>) -> Vec<Rule> {
    let mut rules = Vec::new();
    let Some(list) = root.get("tokenColors").and_then(|t| t.as_array()) else {
        return rules;
    };
    for entry in list {
        let Some(color) = entry
            .get("settings")
            .and_then(|s| s.get("foreground"))
            .and_then(|f| color_of(f, None))
        else {
            continue;
        };
        let scopes: Vec<String> = match entry.get("scope") {
            Some(serde_json::Value::String(s)) => {
                s.split(',').map(|p| p.trim().to_owned()).collect()
            }
            Some(serde_json::Value::Array(a)) => a
                .iter()
                .filter_map(|s| s.as_str())
                .flat_map(|s| s.split(',').map(|p| p.trim().to_owned()))
                .collect(),
            // A rule without a scope sets the default text colour.
            _ => vec![String::new()],
        };
        for scope in scopes {
            // `source.rust keyword` style selectors: only the last word names the token.
            let last = scope.split_whitespace().last().unwrap_or("").to_owned();
            rules.push(Rule { scope: last, color });
        }
    }
    rules
}

/// The colour of the most specific rule that covers the first of `scopes` that any rule covers.
/// A rule for `keyword` covers `keyword.control`; later rules win over earlier ones.
fn rule_color(rules: &[Rule], scopes: &[&str]) -> Option<Rgb> {
    for wanted in scopes {
        let mut best: Option<(usize, Rgb)> = None;
        for rule in rules {
            let covers = if wanted.is_empty() {
                rule.scope.is_empty()
            } else {
                !rule.scope.is_empty()
                    && (rule.scope == *wanted
                        || wanted
                            .strip_prefix(rule.scope.as_str())
                            .is_some_and(|rest| rest.starts_with('.')))
            };
            if covers && best.is_none_or(|(len, _)| rule.scope.len() >= len) {
                best = Some((rule.scope.len(), rule.color));
            }
        }
        if let Some((_, color)) = best {
            return Some(color);
        }
    }
    None
}

/// The TextMate scopes that name a kind of code, the most specific first.
fn candidates(scope: Scope) -> &'static [&'static str] {
    match scope {
        Scope::Keyword => &["keyword", "storage.modifier", "storage"],
        Scope::Control => &["keyword.control", "keyword"],
        Scope::Operator => &["keyword.operator", "punctuation.separator.operator"],
        Scope::Punctuation => &["punctuation", "meta.brace"],
        Scope::Bracket => &["punctuation.definition.block", "meta.brace", "punctuation"],
        Scope::String => &["string"],
        Scope::Escape => &["constant.character.escape", "string"],
        Scope::Number => &["constant.numeric"],
        Scope::Constant => &["constant.language", "variable.other.constant", "constant"],
        Scope::Boolean => &["constant.language.boolean", "constant.language"],
        Scope::Comment => &["comment"],
        Scope::DocComment => &[
            "comment.block.documentation",
            "comment.documentation",
            "comment",
        ],
        Scope::Function => &[
            "entity.name.function",
            "support.function",
            "meta.function-call",
        ],
        Scope::Method => &[
            "entity.name.function.member",
            "meta.method",
            "entity.name.function",
            "support.function",
        ],
        Scope::Macro => &[
            "entity.name.function.macro",
            "support.function.macro",
            "meta.preprocessor",
            "entity.name.function",
        ],
        Scope::Type => &[
            "entity.name.type",
            "entity.name.class",
            "support.class",
            "support.type",
        ],
        Scope::BuiltinType => &[
            "support.type.primitive",
            "storage.type.builtin",
            "support.type",
            "storage.type",
        ],
        Scope::Variable => &["variable.other", "variable"],
        Scope::Parameter => &["variable.parameter", "variable"],
        Scope::Property => &[
            "variable.other.property",
            "support.type.property-name",
            "meta.object-literal.key",
            "variable.other.object.property",
        ],
        Scope::Attribute => &[
            "entity.other.attribute-name",
            "meta.attribute",
            "meta.annotation",
        ],
        Scope::Namespace => &[
            "entity.name.namespace",
            "entity.name.module",
            "support.module",
        ],
        Scope::Label => &["entity.name.label", "constant.other.label"],
        Scope::Tag => &["entity.name.tag", "meta.tag"],
        Scope::Heading => &["markup.heading", "entity.name.section"],
        Scope::Emphasis => &["markup.italic", "markup.bold"],
        Scope::Link => &["markup.underline.link", "string.other.link"],
        Scope::Literal => &["string.regexp", "string"],
    }
}

/// `text` without comments and trailing commas, which VS Code's theme files allow and JSON
/// does not.
fn strip_jsonc(text: &str) -> String {
    drop_trailing_commas(&drop_comments(text))
}

/// Run `keep` over the characters outside strings; strings are copied untouched.
fn outside_strings(text: &str, mut step: impl FnMut(&[char], &mut usize, &mut String)) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c == '"' {
            out.push(c);
            i += 1;
            while let Some(&d) = chars.get(i) {
                out.push(d);
                i += 1;
                if d == '\\' {
                    if let Some(&e) = chars.get(i) {
                        out.push(e);
                        i += 1;
                    }
                } else if d == '"' {
                    break;
                }
            }
        } else {
            step(&chars, &mut i, &mut out);
        }
    }
    out
}

fn drop_comments(text: &str) -> String {
    outside_strings(text, |chars, i, out| {
        match (chars.get(*i), chars.get(*i + 1)) {
            (Some('/'), Some('/')) => {
                while chars.get(*i).is_some_and(|c| *c != '\n') {
                    *i += 1;
                }
            }
            (Some('/'), Some('*')) => {
                *i += 2;
                while *i < chars.len()
                    && !(chars.get(*i) == Some(&'*') && chars.get(*i + 1) == Some(&'/'))
                {
                    *i += 1;
                }
                *i += 2;
            }
            (Some(c), _) => {
                out.push(*c);
                *i += 1;
            }
            (None, _) => *i += 1,
        }
    })
}

fn drop_trailing_commas(text: &str) -> String {
    outside_strings(text, |chars, i, out| {
        let Some(&c) = chars.get(*i) else {
            *i += 1;
            return;
        };
        if c == ',' {
            let mut j = *i + 1;
            while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                j += 1;
            }
            if !matches!(chars.get(j), Some('}' | ']')) {
                out.push(',');
            }
        } else {
            out.push(c);
        }
        *i += 1;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: &str = r##"{
        // a comment before the name
        "name": "Midnight",
        "type": "dark",
        "colors": {
            "editor.background": "#101820",
            "editor.foreground": "#e0e0e0",
            "editor.selectionBackground": "#ffffff40",
            "editorLineNumber.foreground": "#667788",
            "editorCursor.foreground": "#ffcc00",
        },
        "tokenColors": [
            { "scope": ["comment", "punctuation.definition.comment"], "settings": { "foreground": "#556677", "fontStyle": "italic" } },
            { "scope": "keyword", "settings": { "foreground": "#ff5577" } },
            { "scope": "keyword.control", "settings": { "foreground": "#ff9900" } },
            { "scope": "string, constant.character.escape", "settings": { "foreground": "#99cc66" } },
            { "scope": "entity.name.function", "settings": { "foreground": "#66ccff" } },
            { "settings": { "foreground": "#dddddd" } }, /* default text */
        ]
    }"##;

    #[test]
    fn a_vscode_theme_becomes_a_whole_set_of_colours() {
        let t = import_vscode(THEME).expect("theme");
        assert_eq!(t.name, "Midnight");
        assert!(t.dark);
        let get = |k: &str| t.overrides.get(k).map(String::as_str);
        assert_eq!(get("editor.background"), Some("#101820"));
        assert_eq!(get("editor.line_numbers"), Some("#667788"));
        assert_eq!(get("editor.cursor"), Some("#ffcc00"));
        assert_eq!(get("syntax.comment"), Some("#556677"));
        // `keyword` covers the scopes with no rule of their own; `keyword.control` has one.
        assert_eq!(get("syntax.keyword"), Some("#ff5577"));
        assert_eq!(get("syntax.control"), Some("#ff9900"));
        assert_eq!(get("syntax.string"), Some("#99cc66"));
        assert_eq!(get("syntax.escape"), Some("#99cc66"));
        assert_eq!(get("syntax.function"), Some("#66ccff"));
        // Every slot has a colour, including the ones the theme never mentions.
        assert_eq!(t.overrides.len(), Slot::all().count());
        assert!(t.overrides.values().all(|v| Rgb::parse(v).is_some()));
    }

    #[test]
    fn a_translucent_selection_is_laid_over_the_background() {
        let t = import_vscode(THEME).expect("theme");
        let sel = Rgb::parse(&t.overrides["editor.selection"]).expect("colour");
        let bg = Rgb::parse("#101820").expect("bg");
        assert_ne!(sel, bg);
        assert!(sel.0 > bg.0 && sel.0 < 255);
    }

    #[test]
    fn light_themes_and_themes_without_a_type_are_told_apart() {
        let light = import_vscode(r##"{"type":"light","colors":{"editor.background":"#ffffff"}}"##)
            .expect("light");
        assert!(!light.dark);
        let guessed =
            import_vscode(r##"{"colors":{"editor.background":"#fafafa"}}"##).expect("guess");
        assert!(!guessed.dark);
        let dark = import_vscode(r##"{"colors":{"editor.background":"#111111"}}"##).expect("dark");
        assert!(dark.dark);
    }

    #[test]
    fn what_is_not_a_theme_is_refused_with_a_reason() {
        assert!(import_vscode("not json").is_err());
        assert!(import_vscode("[1, 2]").is_err());
        assert!(import_vscode("{}").is_err());
        assert!(import_vscode(&"x".repeat(MAX_BYTES + 1)).is_err());
        // Bad colours are skipped, not fatal.
        let t = import_vscode(r##"{"colors":{"editor.background":"red","editor.foreground":"#12"},"tokenColors":[{"scope":"string","settings":{"foreground":"#abc"}}]}"##)
            .expect("lenient");
        assert_eq!(t.overrides["syntax.string"], "#aabbcc");
    }

    #[test]
    fn comments_and_trailing_commas_are_removed_outside_strings_only() {
        let s = strip_jsonc(
            "{\"a\": \"// not a comment, }\", // gone\n \"b\": [1, 2,],\n /* x */ \"c\": 3,}",
        );
        let v: serde_json::Value = serde_json::from_str(&s).expect("valid");
        assert_eq!(v["a"], "// not a comment, }");
        assert_eq!(v["b"], serde_json::json!([1, 2]));
        assert_eq!(v["c"], 3);
        // An unterminated comment or string does not hang or panic.
        let _ = strip_jsonc("{ /* open");
        let _ = strip_jsonc("{ \"open");
        let _ = strip_jsonc("{ \"esc\\");
    }
}
