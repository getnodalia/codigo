// SPDX-License-Identifier: MIT OR Apache-2.0
//! Code suggestions in grey after the caret.
//!
//! With the setting on, a pause in typing asks the assistant what comes next; `Ctrl+Alt+Space` asks at
//! once whatever the setting says. The answer is kept per tab with the text revision and caret it
//! was made for, and is drawn by the editor only while both still hold. Typing the characters the
//! suggestion starts with uses it up as you go. `Tab` accepts all of it, `Ctrl+Right` (`Alt+Right`
//! on macOS) the next word, `Esc` puts it away.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use codigo_ai::inline::{self, Request};
use codigo_ai::Provider;
use codigo_text::Buffer;
use egui::{Key, Modifiers};

use crate::ai_ui::AiMsg;
use crate::app::{App, Msg};
use crate::editor::Ghost;
use crate::i18n::tr;
use crate::overlays::Overlay;

/// How long typing must pause before a suggestion is asked for.
const DELAY: Duration = Duration::from_millis(600);
/// A file this long is not suggested in: building the request would cost more than it helps.
const MAX_FILE_CHARS: usize = 3_000_000;
/// How many other open files go along as context, and how much of each.
const RELATED_FILES: usize = 3;
const RELATED_CHARS: usize = 1_200;

#[derive(Default)]
pub struct State {
    /// When the next automatic request is due.
    due: Option<Instant>,
    /// Answers to older requests are dropped.
    serial: u64,
    /// The document and length last seen, to tell typing from deleting.
    seen: Option<(u64, usize)>,
    /// Keys read from the keyring, so a request does not ask it again.
    keys: HashMap<Provider, String>,
    /// The error of the last failed automatic request was already shown.
    error_shown: bool,
}

/// What a worker brings back.
pub struct Done {
    serial: u64,
    doc: u64,
    revision: u64,
    caret: usize,
    manual: bool,
    key: Option<(Provider, String)>,
    result: Result<Option<String>, String>,
}

/// Only closing characters may follow the caret on its line: the suggestion is drawn between the
/// caret and them.
fn rest_allows(rest: &str) -> bool {
    rest.chars()
        .all(|c| c.is_whitespace() || ")]}>\"'`;,".contains(c))
}

fn rest_of_line(b: &Buffer, head: usize) -> String {
    b.slice(head..b.line_end(b.line_of(head)))
}

/// What is left of a suggestion after the person typed the start of it.
fn advance(g: &Ghost, b: &Buffer) -> Option<Ghost> {
    let head = b.primary().head;
    if head <= g.caret || b.selections().len() != 1 {
        return None;
    }
    let typed = b.slice(g.caret..head);
    let left = g.text.strip_prefix(typed.as_str())?;
    (!left.is_empty()).then(|| Ghost {
        revision: b.revision(),
        caret: head,
        text: left.to_owned(),
    })
}

/// Call after each frame's editor output: keeps or drops the tab's suggestion, and starts the
/// wait for a new one after typing.
pub fn update(app: &mut App, edited: bool) {
    let enabled = app.settings.ai_inline;
    let Some(tab) = app.tabs.get_mut(app.active) else {
        return;
    };
    let b = tab.doc.buffer();
    let (id, rev, head, len) = (
        tab.doc.id().0,
        b.revision(),
        b.primary().head,
        b.len_chars(),
    );
    let single = b.selections().len() == 1 && b.primary().start() == b.primary().end();
    if let Some(g) = tab.view.ghost.take() {
        let valid = g.revision == rev && g.caret == head && single;
        tab.view.ghost = if valid {
            Some(g)
        } else if single {
            advance(&g, b)
        } else {
            None
        };
    }
    let grew = matches!(app.inline.seen, Some((d, l)) if d == id && len > l && len - l <= 200);
    app.inline.seen = Some((id, len));
    if edited {
        app.inline.serial += 1;
        let kept = tab.view.ghost.is_some();
        app.inline.due = (enabled && grew && single && !kept).then(|| Instant::now() + DELAY);
    } else if !single {
        app.inline.due = None;
    }
}

/// Call every frame: starts the request whose wait is over.
pub fn poll(app: &mut App, ctx: &egui::Context) {
    let Some(due) = app.inline.due else {
        return;
    };
    let now = Instant::now();
    if now < due {
        ctx.request_repaint_after(due - now);
        return;
    }
    app.inline.due = None;
    if app.settings.ai_inline {
        request(app, ctx, false);
    }
}

fn can_suggest(app: &App, ctx: &egui::Context) -> bool {
    if !matches!(app.overlay, Overlay::None)
        || matches!(app.popup, crate::lsp_ui::Popup::Completion(_))
        || app.snippets.active()
    {
        return false;
    }
    let pane = app.active_pane();
    app.tabs
        .get(app.active)
        .is_some_and(|t| ctx.memory(|m| m.has_focus(crate::editor::editor_id(t.doc.id().0, pane))))
}

/// Ask for a suggestion at the caret of the active tab.
pub fn request(app: &mut App, ctx: &egui::Context, manual: bool) {
    if !manual && !can_suggest(app, ctx) {
        return;
    }
    let Some(tab) = app.tabs.get(app.active) else {
        return;
    };
    let b = tab.doc.buffer();
    let head = b.primary().head;
    if b.selections().len() != 1 || b.primary().start() != b.primary().end() {
        return;
    }
    if b.len_chars() > MAX_FILE_CHARS {
        if manual {
            app.toast(tr("This file is too large to suggest code in."));
        }
        return;
    }
    if !rest_allows(&rest_of_line(b, head)) {
        if manual {
            app.toast(tr("There is no suggestion here."));
        }
        return;
    }
    let request = Request {
        file: tab.doc.file_name().unwrap_or_default(),
        language: tab.doc.language().id.to_owned(),
        before: b.slice(head.saturating_sub(inline::MAX_BEFORE)..head),
        after: b.slice(head..(head + inline::MAX_AFTER).min(b.len_chars())),
        related: app
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| *i != app.active && t.doc.path().is_some())
            .take(RELATED_FILES)
            .map(|(_, t)| {
                let n = t.doc.buffer().len_chars().min(RELATED_CHARS);
                (
                    t.doc.file_name().unwrap_or_default(),
                    t.doc.buffer().slice(0..n),
                )
            })
            .collect(),
    };
    if !inline::worth_asking(&request) {
        if manual {
            app.toast(tr("There is no suggestion here."));
        }
        return;
    }
    let (doc, revision) = (tab.doc.id().0, b.revision());
    let mut cfg = crate::ai_ui::config(app);
    if !app.settings.ai_inline_model.trim().is_empty() {
        cfg.model = app.settings.ai_inline_model.trim().to_owned();
    }
    app.inline.serial += 1;
    let serial = app.inline.serial;
    let known = app
        .ai
        .session_keys
        .get(&cfg.provider)
        .or_else(|| app.inline.keys.get(&cfg.provider))
        .cloned();
    let tx = app.sender();
    let repaint = app.egui_ctx().clone();
    let _ = std::thread::Builder::new()
        .name("codigo-inline".into())
        .spawn(move || {
            let mut fetched = None;
            let key = if cfg.provider.needs_key() {
                match known {
                    Some(k) => Some(k),
                    None => {
                        let k = codigo_ai::secret::load(cfg.provider);
                        fetched = k.clone().map(|k| (cfg.provider, k));
                        k
                    }
                }
            } else {
                None
            };
            let result = if cfg.provider.needs_key() && key.is_none() {
                Err(tr("Add your API key in the assistant settings first.").to_owned())
            } else {
                inline::suggest(&cfg, key.as_deref(), &request).map_err(|e| e.to_string())
            };
            let _ = tx.send(Msg::Ai(AiMsg::Inline(Done {
                serial,
                doc,
                revision,
                caret: head,
                manual,
                key: fetched,
                result,
            })));
            repaint.request_repaint();
        });
}

pub fn on_done(app: &mut App, done: Done) {
    if let Some((provider, key)) = done.key {
        app.inline.keys.insert(provider, key);
    }
    if done.serial != app.inline.serial {
        return;
    }
    match done.result {
        Err(e) => {
            if done.manual || !app.inline.error_shown {
                app.inline.error_shown = true;
                app.toast(e);
            }
        }
        Ok(found) => {
            app.inline.error_shown = false;
            let Some(tab) = app.tabs.get_mut(app.active) else {
                return;
            };
            let b = tab.doc.buffer();
            if tab.doc.id().0 != done.doc
                || b.revision() != done.revision
                || b.primary().head != done.caret
            {
                return;
            }
            let Some(mut text) = found else {
                if done.manual {
                    app.toast(tr("There is no suggestion here."));
                }
                return;
            };
            // Something after the caret on its line keeps the suggestion to that line.
            if !rest_of_line(b, done.caret).trim().is_empty() {
                text = text.lines().next().unwrap_or("").to_owned();
            }
            if text.trim().is_empty() {
                return;
            }
            tab.view.ghost = Some(Ghost {
                revision: done.revision,
                caret: done.caret,
                text,
            });
            app.egui_ctx().request_repaint();
        }
    }
}

/// `Tab`, the word key and `Esc` while a suggestion shows. Call before the editor sees the
/// keyboard, after a completion list has had its turn.
pub fn keys(app: &mut App, ctx: &egui::Context, editor_focus: bool) {
    if !editor_focus
        || !matches!(app.overlay, Overlay::None)
        || matches!(app.popup, crate::lsp_ui::Popup::Completion(_))
        || app.snippets.active()
    {
        return;
    }
    let Some(tab) = app.tabs.get_mut(app.active) else {
        return;
    };
    let b = tab.doc.buffer();
    let Some(g) = tab
        .view
        .ghost
        .clone()
        .filter(|g| g.revision == b.revision() && g.caret == b.primary().head)
    else {
        return;
    };
    let word_key = if cfg!(target_os = "macos") {
        Modifiers::ALT
    } else {
        Modifiers::CTRL
    };
    let (all, word, escape) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(word_key, Key::ArrowRight),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if escape {
        tab.view.ghost = None;
        return;
    }
    let piece = if all {
        g.text.clone()
    } else if word {
        inline::first_word(&g.text).to_owned()
    } else {
        return;
    };
    tab.doc.apply(|b| b.insert_text(&piece));
    tab.view.reveal = true;
    let b = tab.doc.buffer();
    app.inline.seen = Some((tab.doc.id().0, b.len_chars()));
    app.inline.due = None;
    tab.view.ghost = g.text.strip_prefix(piece.as_str()).and_then(|left| {
        (!left.is_empty()).then(|| Ghost {
            revision: b.revision(),
            caret: b.primary().head,
            text: left.to_owned(),
        })
    });
}
