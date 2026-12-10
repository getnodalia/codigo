// SPDX-License-Identifier: MIT OR Apache-2.0
//! The next edit, offered where it applies.
//!
//! With the setting on, a pause after typing compares the file with how it was at the previous
//! pause and asks the assistant whether one other line needs the same change. The answer is kept
//! per tab with the text revision it was made for, and the editor draws it at the end of that
//! line. `Tab` applies it, as one undo step, while the line is on screen; `Esc` puts it away.
//! Any edit drops it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use codigo_ai::nextedit::{self, Edit, Request};
use codigo_ai::Provider;
use codigo_text::Edit as TextEdit;
use egui::{Key, Modifiers};

use crate::ai_ui::AiMsg;
use crate::app::{App, Msg};
use crate::editor::NextEdit;
use crate::i18n::tr;
use crate::overlays::Overlay;

/// How long typing must pause before the next edit is asked for.
const DELAY: Duration = Duration::from_millis(900);
/// A file this long is left alone: copying it at every pause would cost more than it helps.
const MAX_CHARS: usize = 200_000;

#[derive(Default)]
pub struct State {
    /// The file as it was at the previous pause, to find what the person just changed.
    snapshot: Option<(u64, String)>,
    due: Option<Instant>,
    /// Answers to older requests are dropped.
    serial: u64,
    keys: HashMap<Provider, String>,
    error_shown: bool,
}

/// What a worker brings back.
pub struct Done {
    serial: u64,
    doc: u64,
    revision: u64,
    key: Option<(Provider, String)>,
    result: Result<Option<Edit>, String>,
}

/// Call after each frame's editor output.
pub fn update(app: &mut App, edited: bool) {
    let enabled = app.settings.ai_next_edit;
    let Some(tab) = app.tabs.get_mut(app.active) else {
        return;
    };
    let id = tab.doc.id().0;
    if !matches!(&app.next_edit.snapshot, Some((d, _)) if *d == id) {
        // A tab seen for the first time: its text now is the starting point, not a change.
        let b = tab.doc.buffer();
        app.next_edit.snapshot = (enabled && b.len_chars() <= MAX_CHARS).then(|| (id, b.text()));
        app.next_edit.due = None;
    }
    if edited {
        app.next_edit.serial += 1;
        tab.view.next_edit = None;
        app.next_edit.due = enabled.then(|| Instant::now() + DELAY);
    } else if !enabled {
        app.next_edit.due = None;
        app.next_edit.snapshot = None;
    }
}

/// Call every frame: starts the request whose wait is over.
pub fn poll(app: &mut App, ctx: &egui::Context) {
    let Some(due) = app.next_edit.due else {
        return;
    };
    let now = Instant::now();
    if now < due {
        ctx.request_repaint_after(due - now);
        return;
    }
    app.next_edit.due = None;
    if app.settings.ai_next_edit {
        request(app, ctx);
    }
}

fn editor_has_focus(app: &App, ctx: &egui::Context) -> bool {
    let pane = app.active_pane();
    app.tabs
        .get(app.active)
        .is_some_and(|t| ctx.memory(|m| m.has_focus(crate::editor::editor_id(t.doc.id().0, pane))))
}

fn busy(app: &App) -> bool {
    !matches!(app.overlay, Overlay::None)
        || matches!(app.popup, crate::lsp_ui::Popup::Completion(_))
        || app.snippets.active()
}

fn request(app: &mut App, ctx: &egui::Context) {
    if busy(app) || !editor_has_focus(app, ctx) {
        return;
    }
    let Some(tab) = app.tabs.get(app.active) else {
        return;
    };
    let b = tab.doc.buffer();
    let id = tab.doc.id().0;
    if b.len_chars() > MAX_CHARS {
        app.next_edit.snapshot = None;
        return;
    }
    let text = b.text();
    let Some((_, old)) = app.next_edit.snapshot.replace((id, text.clone())) else {
        return;
    };
    let Some(change) = nextedit::changed_region(&old, &text) else {
        return;
    };
    // Typing blank lines or spaces says nothing about what comes next.
    if change.after.iter().all(|l| l.trim().is_empty()) && change.before.is_empty() {
        return;
    }
    if text.lines().count() < 3 {
        return;
    }
    let request = Request {
        file: tab.doc.file_name().unwrap_or_default(),
        language: tab.doc.language().id.to_owned(),
        text: nextedit::numbered(&text, change.first_line, nextedit::MAX_FILE_CHARS),
        change,
    };
    let revision = b.revision();
    let mut cfg = crate::ai_ui::config(app);
    if !app.settings.ai_inline_model.trim().is_empty() {
        cfg.model = app.settings.ai_inline_model.trim().to_owned();
    }
    app.next_edit.serial += 1;
    let serial = app.next_edit.serial;
    let known = app
        .ai
        .session_keys
        .get(&cfg.provider)
        .or_else(|| app.next_edit.keys.get(&cfg.provider))
        .cloned();
    let tx = app.sender();
    let repaint = app.egui_ctx().clone();
    let _ = std::thread::Builder::new()
        .name("codigo-next-edit".into())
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
                let lines: Vec<&str> = text.lines().collect();
                nextedit::suggest(&cfg, key.as_deref(), &request, &lines).map_err(|e| e.to_string())
            };
            let _ = tx.send(Msg::Ai(AiMsg::NextEdit(Done {
                serial,
                doc: id,
                revision,
                key: fetched,
                result,
            })));
            repaint.request_repaint();
        });
}

pub fn on_done(app: &mut App, done: Done) {
    if let Some((provider, key)) = done.key {
        app.next_edit.keys.insert(provider, key);
    }
    if done.serial != app.next_edit.serial {
        return;
    }
    match done.result {
        Err(e) => {
            if !app.next_edit.error_shown {
                app.next_edit.error_shown = true;
                app.toast(e);
            }
        }
        Ok(found) => {
            app.next_edit.error_shown = false;
            let Some(tab) = app.tabs.get_mut(app.active) else {
                return;
            };
            if tab.doc.id().0 != done.doc || tab.doc.buffer().revision() != done.revision {
                return;
            }
            tab.view.next_edit = found.map(|e| NextEdit {
                revision: done.revision,
                line: e.line,
                text: e.text,
            });
            app.egui_ctx().request_repaint();
        }
    }
}

/// `Tab` and `Esc` while a next edit shows. Call after the caret suggestion has had its turn.
pub fn keys(app: &mut App, ctx: &egui::Context, editor_focus: bool) {
    if !editor_focus || busy(app) {
        return;
    }
    let Some(tab) = app.tabs.get_mut(app.active) else {
        return;
    };
    let b = tab.doc.buffer();
    let Some(next) = tab
        .view
        .next_edit
        .clone()
        .filter(|n| n.revision == b.revision() && tab.view.next_edit_shown)
    else {
        return;
    };
    let (accept, dismiss) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::Tab),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if dismiss {
        tab.view.next_edit = None;
        return;
    }
    if !accept {
        return;
    }
    let b = tab.doc.buffer();
    if next.line >= b.line_count() {
        tab.view.next_edit = None;
        return;
    }
    let (start, end) = (b.line_start(next.line), b.line_end(next.line));
    let caret = start + next.text.chars().count();
    tab.doc.apply(|b| {
        let changes = b
            .apply_edits(vec![TextEdit::new(start..end, next.text.clone())])
            .unwrap_or_default();
        if !changes.is_empty() {
            b.set_cursor(caret);
        }
        changes
    });
    tab.view.next_edit = None;
    tab.view.reveal = true;
    // What was just applied is itself a change: ask soon whether it asks for another one.
    app.next_edit.due = Some(Instant::now() + Duration::from_millis(250));
    app.next_edit.serial += 1;
}
