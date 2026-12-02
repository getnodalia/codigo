// SPDX-License-Identifier: MIT OR Apache-2.0
//! The answers to hover, definition and completion requests, read defensively: a server's reply
//! can take any of several shapes, and none of it is trusted.

use serde_json::Value;

use crate::diagnostics::parse_range;
use crate::position::Range;

const MAX_EDITS: usize = 20_000;
const MAX_FILES: usize = 200;
const MAX_EDIT_TEXT: usize = 2_000_000;

const MAX_LOCATIONS: usize = 200;
const MAX_HOVER_CHARS: usize = 8_000;
const MAX_ITEMS: usize = 2_000;
const MAX_TEXT: usize = 2_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}

/// `Location`, `Location[]` or `LocationLink[]`, whichever the server sent. Anything else is empty.
pub fn parse_locations(value: &Value) -> Vec<Location> {
    let one = |v: &Value| -> Option<Location> {
        // A LocationLink names the target; its selection range is the identifier itself.
        if let Some(uri) = v.get("targetUri") {
            let range = v
                .get("targetSelectionRange")
                .or_else(|| v.get("targetRange"))?;
            return Some(Location {
                uri: uri.as_str()?.to_owned(),
                range: parse_range(range)?,
            });
        }
        Some(Location {
            uri: v.get("uri")?.as_str()?.to_owned(),
            range: parse_range(v.get("range")?)?,
        })
    };
    match value {
        Value::Array(items) => items.iter().filter_map(one).take(MAX_LOCATIONS).collect(),
        Value::Object(_) => one(value).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The text of a hover, as markdown or plain text. `None` when the server had nothing to say.
pub fn parse_hover(value: &Value) -> Option<String> {
    fn text_of(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| text_of(x, out)),
            Value::Object(o) => {
                let Some(body) = o.get("value").and_then(Value::as_str) else {
                    return;
                };
                // A MarkedString with a language is code.
                match o.get("language").and_then(Value::as_str) {
                    Some(lang) => out.push(format!("```{lang}\n{body}\n```")),
                    None => out.push(body.to_owned()),
                }
            }
            _ => {}
        }
    }
    let mut parts = Vec::new();
    text_of(value.get("contents")?, &mut parts);
    let joined = parts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if joined.is_empty() {
        return None;
    }
    Some(joined.chars().take(MAX_HOVER_CHARS).collect())
}

/// The longest signature label or documentation kept.
const MAX_SIGNATURE_CHARS: usize = 2_000;
/// More parameters than this is not a signature, it is a hostile reply.
const MAX_PARAMETERS: usize = 200;

/// A function's signature as a server describes it for the call being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignatureHelp {
    pub label: String,
    /// The char range in `label` of each parameter the server located.
    pub parameters: Vec<Option<(usize, usize)>>,
    /// The parameter the caret is on.
    pub active: Option<usize>,
    pub documentation: Option<String>,
}

impl SignatureHelp {
    /// The char range of the active parameter in the label.
    pub fn active_range(&self) -> Option<(usize, usize)> {
        self.parameters.get(self.active?).copied().flatten()
    }
}

/// Read a `textDocument/signatureHelp` reply: the signature the server says is active, with the
/// parameter under the caret. `None` when there is no signature.
pub fn parse_signature_help(value: &Value) -> Option<SignatureHelp> {
    let signatures = value.get("signatures")?.as_array()?;
    let index = value
        .get("activeSignature")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let signature = signatures.get(index).or_else(|| signatures.first())?;
    let label: Vec<char> = signature
        .get("label")?
        .as_str()?
        .chars()
        .take(MAX_SIGNATURE_CHARS)
        .collect();
    if label.is_empty() {
        return None;
    }
    // Protocol offsets are UTF-16. Clamp them to the visible prefix.
    let utf16_to_char_index = |units: u64| -> usize {
        let mut seen = 0u64;
        for (i, c) in label.iter().enumerate() {
            if seen >= units {
                return i;
            }
            seen += c.len_utf16() as u64;
        }
        label.len()
    };
    let parameters: Vec<Option<(usize, usize)>> = signature
        .get("parameters")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .take(MAX_PARAMETERS)
                .map(|p| match p.get("label")? {
                    Value::String(text) => {
                        let needle: Vec<char> =
                            text.chars().take(MAX_SIGNATURE_CHARS + 1).collect();
                        if needle.is_empty() {
                            return None;
                        }
                        label
                            .windows(needle.len())
                            .position(|w| w == needle.as_slice())
                            .map(|at| (at, at + needle.len()))
                    }
                    Value::Array(pair) => {
                        let a = utf16_to_char_index(pair.first()?.as_u64()?);
                        let b = utf16_to_char_index(pair.get(1)?.as_u64()?);
                        (a < b).then_some((a, b))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let active = signature
        .get("activeParameter")
        .or_else(|| value.get("activeParameter"))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n < parameters.len());
    let documentation = signature.get("documentation").and_then(|d| match d {
        Value::String(s) => Some(s.as_str()),
        Value::Object(o) => o.get("value").and_then(Value::as_str),
        _ => None,
    });
    let documentation = documentation
        .map(|d| {
            d.trim()
                .chars()
                .take(MAX_SIGNATURE_CHARS)
                .collect::<String>()
        })
        .filter(|d| !d.is_empty());
    Some(SignatureHelp {
        label: label.into_iter().collect(),
        parameters,
        active,
        documentation,
    })
}

/// One replacement a server asks for: the range, and the text that takes its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

/// The edits a server wants made to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdits {
    pub uri: String,
    pub edits: Vec<TextEdit>,
}

fn parse_edit(v: &Value) -> Option<TextEdit> {
    let text = v.get("newText")?.as_str()?;
    if text.len() > MAX_EDIT_TEXT {
        return None;
    }
    Some(TextEdit {
        range: parse_range(v.get("range")?)?,
        new_text: text.to_owned(),
    })
}

/// `TextEdit[]`, the answer to a formatting request. Anything else is no edits.
pub fn parse_text_edits(value: &Value) -> Vec<TextEdit> {
    value
        .as_array()
        .map(|a| a.iter().filter_map(parse_edit).take(MAX_EDITS).collect())
        .unwrap_or_default()
}

/// A `WorkspaceEdit`, in either of its shapes (`changes` or `documentChanges`). Creating,
/// renaming and deleting files is not supported: those entries are skipped.
pub fn parse_workspace_edit(value: &Value) -> Vec<FileEdits> {
    let mut out: Vec<FileEdits> = Vec::new();
    let mut add = |uri: &str, edits: Vec<TextEdit>| {
        if edits.is_empty() || out.len() >= MAX_FILES {
            return;
        }
        match out.iter_mut().find(|f| f.uri == uri) {
            Some(f) => f.edits.extend(edits),
            None => out.push(FileEdits {
                uri: uri.to_owned(),
                edits,
            }),
        }
    };
    if let Some(changes) = value.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            add(uri, parse_text_edits(edits));
        }
    }
    if let Some(docs) = value.get("documentChanges").and_then(Value::as_array) {
        for d in docs {
            let uri = d
                .get("textDocument")
                .and_then(|t| t.get("uri"))
                .and_then(Value::as_str);
            let edits = d.get("edits").map(parse_text_edits);
            if let (Some(uri), Some(edits)) = (uri, edits) {
                add(uri, edits);
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: Option<String>,
    /// The protocol's `CompletionItemKind`, 1 to 25; 0 when unknown.
    pub kind: u8,
    /// What replaces the word being typed.
    pub insert: String,
    /// What the typed prefix is matched against.
    pub filter: String,
    sort: String,
}

/// `CompletionItem[]` or a `CompletionList`, ordered the way the server asked.
pub fn parse_completion(value: &Value) -> Vec<CompletionItem> {
    let items = match value {
        Value::Array(a) => a.as_slice(),
        Value::Object(o) => o
            .get("items")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
        _ => &[],
    };
    let mut out: Vec<CompletionItem> = items
        .iter()
        .filter_map(parse_item)
        .take(MAX_ITEMS)
        .collect();
    out.sort_by(|a, b| a.sort.cmp(&b.sort));
    out
}

fn parse_item(v: &Value) -> Option<CompletionItem> {
    let cap = |s: &str| s.chars().take(MAX_TEXT).collect::<String>();
    let label = cap(v.get("label")?.as_str()?);
    if label.is_empty() {
        return None;
    }
    let raw = v
        .get("textEdit")
        .and_then(|e| e.get("newText"))
        .and_then(Value::as_str)
        .or_else(|| v.get("insertText").and_then(Value::as_str))
        .unwrap_or(&label);
    let insert = if v.get("insertTextFormat").and_then(Value::as_u64) == Some(2) {
        strip_snippet(&cap(raw))
    } else {
        cap(raw)
    };
    let filter = v
        .get("filterText")
        .and_then(Value::as_str)
        .map_or_else(|| label.clone(), cap);
    let sort = v
        .get("sortText")
        .and_then(Value::as_str)
        .map_or_else(|| label.clone(), cap);
    Some(CompletionItem {
        detail: v.get("detail").and_then(Value::as_str).map(cap),
        kind: v
            .get("kind")
            .and_then(Value::as_u64)
            .and_then(|k| u8::try_from(k).ok())
            .unwrap_or(0),
        label,
        insert,
        filter,
        sort,
    })
}

/// A snippet as plain text: `$0` and `$1` vanish, `${1:name}` becomes `name`, `\$` is `$`.
pub fn strip_snippet(snippet: &str) -> String {
    let chars: Vec<char> = snippet.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            '$' if chars.get(i + 1).is_some_and(char::is_ascii_digit) => {
                i += 1;
                while chars.get(i).is_some_and(char::is_ascii_digit) {
                    i += 1;
                }
            }
            '$' if chars.get(i + 1) == Some(&'{') => {
                i += 2;
                while chars.get(i).is_some_and(char::is_ascii_digit) {
                    i += 1;
                }
                if chars.get(i) == Some(&':') {
                    i += 1;
                }
                // The placeholder runs to the matching brace; it may hold placeholders itself.
                let mut depth = 1;
                let mut inner = String::new();
                while i < chars.len() {
                    match chars[i] {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    inner.push(chars[i]);
                    i += 1;
                }
                out.push_str(&strip_snippet(&inner));
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// The most code actions a server's answer keeps.
const MAX_ACTIONS: usize = 100;
const MAX_TITLE: usize = 200;

/// One thing a server offers to do at a place: a quick fix or a refactoring that is a set of text
/// edits. Actions that only run a server-side command are left out: nothing here can run them,
/// and offering them would be a button that does nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    /// `quickfix`, `refactor.extract`, `source.organizeImports`... when the server says.
    pub kind: Option<String>,
    /// The server's pick for the diagnostic at hand.
    pub preferred: bool,
    pub edits: Vec<FileEdits>,
}

/// The answer to `textDocument/codeAction`: `(Command | CodeAction)[]`. Disabled actions, commands
/// and actions with no edit are skipped; preferred ones come first.
pub fn parse_code_actions(value: &Value) -> Vec<CodeAction> {
    let mut out: Vec<CodeAction> = value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    if v.get("disabled").is_some() {
                        return None;
                    }
                    let title: String = v.get("title")?.as_str()?.chars().take(MAX_TITLE).collect();
                    let edits = v.get("edit").map(parse_workspace_edit)?;
                    if title.trim().is_empty() || edits.is_empty() {
                        return None;
                    }
                    Some(CodeAction {
                        title,
                        kind: v.get("kind").and_then(Value::as_str).map(str::to_owned),
                        preferred: v.get("isPreferred").and_then(Value::as_bool) == Some(true),
                        edits,
                    })
                })
                .take(MAX_ACTIONS)
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|a| !a.preferred);
    out
}

/// The most symbols read from one reply, and the deepest nesting kept.
const MAX_SYMBOLS: usize = 5_000;
const MAX_SYMBOL_DEPTH: usize = 32;

/// One entry of a file's outline: a function, a type, a field…, in the order the file has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// What the server says about it (a signature, a type), when it says anything.
    pub detail: Option<String>,
    /// The protocol's `SymbolKind` number (12 is a function, 5 a class…).
    pub kind: u32,
    /// How many symbols contain this one.
    pub depth: usize,
    /// Where the name is: a line and a UTF-16 column.
    pub line: u32,
    pub character: u32,
}

/// Read a `textDocument/documentSymbol` reply: `DocumentSymbol[]` (a tree) or
/// `SymbolInformation[]` (a flat list that may name a container). Either way the result is a
/// flat list in file order with each symbol's depth.
pub fn parse_document_symbols(value: &Value) -> Vec<Symbol> {
    let mut out = Vec::new();
    if let Some(list) = value.as_array() {
        for item in list {
            read_symbol(item, 0, &mut out);
            if out.len() >= MAX_SYMBOLS {
                break;
            }
        }
    }
    out
}

fn read_symbol(item: &Value, depth: usize, out: &mut Vec<Symbol>) {
    if out.len() >= MAX_SYMBOLS {
        return;
    }
    let Some(name) = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    else {
        return;
    };
    // A DocumentSymbol has `selectionRange` (the name) and `range` (the whole body); a
    // SymbolInformation has `location.range`.
    let range = item
        .get("selectionRange")
        .or_else(|| item.get("range"))
        .or_else(|| item.get("location").and_then(|l| l.get("range")))
        .and_then(parse_range);
    let Some(range) = range else { return };
    out.push(Symbol {
        name: name.chars().take(MAX_TEXT).collect(),
        detail: item
            .get("detail")
            .or_else(|| item.get("containerName"))
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .map(|d| d.chars().take(MAX_TEXT).collect()),
        kind: item
            .get("kind")
            .and_then(Value::as_u64)
            .and_then(|k| u32::try_from(k).ok())
            .unwrap_or(0),
        depth,
        line: range.start.line,
        character: range.start.character,
    });
    if depth < MAX_SYMBOL_DEPTH {
        if let Some(children) = item.get("children").and_then(Value::as_array) {
            for child in children {
                read_symbol(child, depth + 1, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(l: u64) -> Value {
        json!({"start": {"line": l, "character": 1}, "end": {"line": l, "character": 4}})
    }

    #[test]
    fn locations_in_every_shape() {
        let one = json!({"uri": "file:///a.rs", "range": range(2)});
        assert_eq!(parse_locations(&one).len(), 1);
        assert_eq!(parse_locations(&json!([one.clone(), one])).len(), 2);
        let link = json!([{"targetUri": "file:///b.rs", "targetRange": range(1), "targetSelectionRange": range(7)}]);
        let got = parse_locations(&link);
        assert_eq!(got[0].uri, "file:///b.rs");
        assert_eq!(got[0].range.start.line, 7);
        assert!(parse_locations(&Value::Null).is_empty());
        assert!(parse_locations(&json!([{"uri": 5}, "x"])).is_empty());
    }

    #[test]
    fn hover_contents_in_every_shape() {
        let md = json!({"contents": {"kind": "markdown", "value": " fn x() \n"}});
        assert_eq!(parse_hover(&md).as_deref(), Some("fn x()"));
        assert_eq!(
            parse_hover(&json!({"contents": "plain"})).as_deref(),
            Some("plain")
        );
        let marked = json!({"contents": [{"language": "rust", "value": "let a"}, "docs"]});
        assert_eq!(
            parse_hover(&marked).as_deref(),
            Some("```rust\nlet a\n```\n\ndocs")
        );
        assert_eq!(parse_hover(&json!({"contents": ""})), None);
        assert_eq!(parse_hover(&Value::Null), None);
        let huge = json!({"contents": "a".repeat(100_000)});
        assert_eq!(parse_hover(&huge).map(|s| s.len()), Some(MAX_HOVER_CHARS));
    }

    #[test]
    fn completion_items_are_ordered_and_read_from_a_list_or_array() {
        let list = json!({"isIncomplete": false, "items": [
            {"label": "zeta", "sortText": "2"},
            {"label": "alpha", "kind": 3, "detail": "fn()", "sortText": "1",
             "textEdit": {"newText": "alpha()", "range": range(0)}},
            {"label": ""},
            {"nolabel": true}
        ]});
        let got = parse_completion(&list);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].label, "alpha");
        assert_eq!(got[0].insert, "alpha()");
        assert_eq!(got[0].kind, 3);
        assert_eq!(got[1].insert, "zeta");
        assert_eq!(parse_completion(&json!([{"label": "x"}])).len(), 1);
        assert!(parse_completion(&json!(7)).is_empty());
    }

    #[test]
    fn snippets_become_plain_text() {
        assert_eq!(
            strip_snippet("println!(\"${1:msg}\")$0"),
            "println!(\"msg\")"
        );
        assert_eq!(strip_snippet("a\\$b ${2} $3"), "a$b  ");
        assert_eq!(strip_snippet("${1:a ${2:b}} end"), "a b end");
        assert_eq!(strip_snippet("${1:unclosed"), "unclosed");
        let item = json!({"label": "f", "insertText": "f(${1:x})", "insertTextFormat": 2});
        assert_eq!(parse_completion(&json!([item]))[0].insert, "f(x)");
    }

    #[test]
    fn edits_are_read_in_both_workspace_shapes() {
        let edit = json!({"range": range(1), "newText": "x"});
        assert_eq!(
            parse_text_edits(&json!([edit.clone(), {"newText": 1}])).len(),
            1
        );
        assert!(parse_text_edits(&Value::Null).is_empty());
        let a = json!({"changes": {"file:///a.rs": [edit.clone()], "file:///b.rs": []}});
        let got = parse_workspace_edit(&a);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].uri, "file:///a.rs");
        let b = json!({"documentChanges": [
            {"textDocument": {"uri": "file:///c.rs", "version": 1}, "edits": [edit.clone()]},
            {"kind": "rename", "oldUri": "file:///c.rs", "newUri": "file:///d.rs"},
            {"textDocument": {"uri": "file:///c.rs"}, "edits": [edit]}
        ]});
        let got = parse_workspace_edit(&b);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].edits.len(), 2);
        assert!(parse_workspace_edit(&json!(3)).is_empty());
    }
    #[test]
    fn code_actions_keep_edits_and_drop_commands_and_disabled() {
        let edit = json!({"changes": {"file:///a.rs": [{"range": range(1), "newText": "x"}]}});
        let v = json!([
            {"title": "Add import", "kind": "quickfix", "edit": edit.clone()},
            {"title": "Use this", "isPreferred": true, "edit": edit.clone()},
            {"title": "Run a command", "command": {"title": "x", "command": "do"}},
            {"title": "Off", "disabled": {"reason": "no"}, "edit": edit.clone()},
            {"title": "Empty", "edit": {"changes": {}}},
            {"title": "  ", "edit": edit.clone()},
            {"command": "bare", "title": "Command", "arguments": []},
            "junk", 5
        ]);
        let got = parse_code_actions(&v);
        let titles: Vec<_> = got.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["Use this", "Add import"], "preferred first");
        assert_eq!(got[1].kind.as_deref(), Some("quickfix"));
        assert!(got[0].preferred && !got[1].preferred);
        assert_eq!(got[0].edits[0].uri, "file:///a.rs");
        assert!(parse_code_actions(&Value::Null).is_empty());
        assert!(parse_code_actions(&json!({"title": "x"})).is_empty());
    }

    #[test]
    fn a_flood_of_code_actions_is_capped() {
        let edit = json!({"changes": {"file:///a.rs": [{"range": range(1), "newText": "x"}]}});
        let many: Vec<Value> = (0..500)
            .map(|n| json!({"title": format!("a{n}"), "edit": edit.clone()}))
            .collect();
        assert_eq!(parse_code_actions(&Value::Array(many)).len(), MAX_ACTIONS);
    }

    #[test]
    fn signature_help_locates_the_active_parameter_in_both_label_forms() {
        let by_text = json!({"signatures":[{"label":"add(a: i32, b: i32)",
            "parameters":[{"label":"a: i32"},{"label":"b: i32"}],"activeParameter":1}]});
        let h = parse_signature_help(&by_text).expect("signature");
        assert_eq!(h.label, "add(a: i32, b: i32)");
        assert_eq!(h.active_range(), Some((12, 18)));
        let by_offsets = json!({"activeSignature":1,"signatures":[
            {"label":"ignored()"},
            {"label":"f(é, y)","parameters":[{"label":[2,3]},{"label":[5,6]}],"activeParameter":0,
             "documentation":{"kind":"markdown","value":" Adds. "}}]});
        let h = parse_signature_help(&by_offsets).expect("signature");
        assert_eq!(h.label, "f(é, y)");
        assert_eq!(h.active_range(), Some((2, 3)));
        assert_eq!(h.documentation.as_deref(), Some("Adds."));
    }

    #[test]
    fn signature_help_locates_parameters_within_the_visible_label() {
        let reply = json!({
            "signatures": [{
                "label": format!("{}extra", "x".repeat(MAX_SIGNATURE_CHARS)),
                "parameters": [
                    {"label": "extra"},
                    {"label": [MAX_SIGNATURE_CHARS - 1, MAX_SIGNATURE_CHARS + 5]}
                ],
                "activeParameter": 1
            }]
        });
        let help = parse_signature_help(&reply).expect("signature");
        assert_eq!(help.label.len(), MAX_SIGNATURE_CHARS);
        assert_eq!(help.parameters[0], None);
        assert_eq!(
            help.active_range(),
            Some((MAX_SIGNATURE_CHARS - 1, MAX_SIGNATURE_CHARS))
        );
    }

    #[test]
    fn signature_help_survives_hostile_replies() {
        assert!(parse_signature_help(&json!(null)).is_none());
        assert!(parse_signature_help(&json!({"signatures":[]})).is_none());
        assert!(parse_signature_help(&json!({"signatures":[{"label":""}]})).is_none());
        let wild = json!({"activeSignature":99,"signatures":[{"label":"f(x)",
            "parameters":[{"label":[9,2]},{"label":[0,9999]},{"label":""},{"label":7}],
            "activeParameter":4000000000u64}]});
        let h = parse_signature_help(&wild).expect("falls back to the first signature");
        assert_eq!(h.active, None);
        assert_eq!(h.parameters[0], None);
        assert_eq!(h.parameters[1], Some((0, 4)));
        assert_eq!(h.parameters[2], None);
        assert_eq!(h.parameters[3], None);
    }

    #[test]
    fn document_symbols_flatten_a_tree_and_a_flat_list() {
        let tree = json!([
            {"name": "Config", "kind": 23, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 9, "character": 1}},
             "selectionRange": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 13}},
             "children": [
               {"name": "load", "detail": "fn() -> Config", "kind": 6,
                "range": {"start": {"line": 2, "character": 4}, "end": {"line": 4, "character": 5}},
                "selectionRange": {"start": {"line": 2, "character": 11}, "end": {"line": 2, "character": 15}}}
             ]},
            {"name": "main", "kind": 12,
             "range": {"start": {"line": 11, "character": 0}, "end": {"line": 12, "character": 1}},
             "selectionRange": {"start": {"line": 11, "character": 3}, "end": {"line": 11, "character": 7}}}
        ]);
        let symbols = parse_document_symbols(&tree);
        let names: Vec<(&str, usize, u32)> = symbols
            .iter()
            .map(|s| (s.name.as_str(), s.depth, s.line))
            .collect();
        assert_eq!(names, [("Config", 0, 0), ("load", 1, 2), ("main", 0, 11)]);
        assert_eq!(symbols[0].character, 7);
        assert_eq!(symbols[1].detail.as_deref(), Some("fn() -> Config"));

        let flat = json!([
            {"name": "run", "kind": 12, "containerName": "app",
             "location": {"uri": "file:///a.rs",
                          "range": {"start": {"line": 5, "character": 1}, "end": {"line": 6, "character": 0}}}}
        ]);
        let symbols = parse_document_symbols(&flat);
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].detail.as_deref(), Some("app"));
        assert_eq!((symbols[0].line, symbols[0].character), (5, 1));
    }

    #[test]
    fn document_symbols_survive_hostile_replies() {
        for junk in [
            json!(null),
            json!(7),
            json!("x"),
            json!({"a": 1}),
            json!([null, 3, {}, {"name": ""}, {"name": "x"}]),
        ] {
            assert!(parse_document_symbols(&junk).is_empty());
        }
        // A tree nested far past the limit is cut, not followed to the bottom.
        let mut node = json!({"name": "leaf", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}});
        for _ in 0..500 {
            node = json!({"name": "n", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "children": [node]});
        }
        let symbols = parse_document_symbols(&json!([node]));
        assert!(symbols.len() <= MAX_SYMBOL_DEPTH + 1);
        // And a huge flat list is capped.
        let many: Vec<Value> = (0..MAX_SYMBOLS + 50)
            .map(|i| json!({"name": format!("s{i}"), "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}}}))
            .collect();
        assert_eq!(
            parse_document_symbols(&Value::Array(many)).len(),
            MAX_SYMBOLS
        );
    }
}
