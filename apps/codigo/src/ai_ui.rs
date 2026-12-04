// SPDX-License-Identifier: MIT OR Apache-2.0
//! The assistant: a panel to talk with a model about the open code, commands that ask it to
//! explain, fix, refactor, document or test the selection, and the settings (provider, model,
//! key). Nothing is sent until the person asks; the key lives in the system's keyring and goes
//! only to the provider's own host. Every call runs on a worker thread and comes back as an
//! [`AiMsg`].

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use codigo_ai::agent::{self, Approval, Ask, Event, Finish, Host, Job};
use codigo_ai::context::{self, Active, Context};
use codigo_ai::edits::{self, Change, FileEdit, Locate};
use codigo_ai::prompts::{self, Task};
use codigo_ai::tools::Kind;
use codigo_ai::{Config, Message, Provider};
use codigo_engine::DocId;
use codigo_text::Edit;
use egui::{Align2, FontId, RichText, ScrollArea, Ui};
use nodalia_theme::creator::{self as cr, Look};
use nodalia_theme::font_size;
use nodalia_theme::for_egui::color;

use crate::app::{App, Msg, Panel};
use crate::i18n::{tr, trf};
use crate::overlays::{heading, modal, Overlay, Shown};

/// How many earlier turns go along with a new question.
const HISTORY_TURNS: usize = 8;

/// Where the code of an answer goes if the person applies it: the text it was asked about.
#[derive(Clone, Debug)]
pub struct Target {
    pub doc: DocId,
    pub range: Range<usize>,
    /// The revision of the text when it was asked about; a changed file is never overwritten.
    pub revision: u64,
    pub file: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    User,
    Assistant,
    /// An error from the provider or the setup, shown in the conversation.
    Problem,
    /// Something the assistant did: read a file, ran a command, changed code.
    Activity,
}

/// Where a step of the assistant's work stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Going {
    Running,
    /// Waiting for the person to allow it.
    Asking,
    Done,
    Failed,
    /// The person said no, or stopped the work.
    Denied,
}

/// One thing the assistant did, shown as a line the person can open.
pub struct Activity {
    pub call: String,
    pub kind: Kind,
    pub title: String,
    pub going: Going,
    pub summary: String,
    pub output: String,
    pub diff: Option<agent::Diff>,
    /// Why it asks, when it asks without the person having said to.
    pub reason: Option<&'static str>,
    /// Where the answer to the question goes.
    pub reply: Option<Sender<bool>>,
}

/// Where a proposed change stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stand {
    Pending,
    Applied,
    Rejected,
    /// Why it could not be applied.
    Failed(String),
}

/// A change the assistant proposed to a file, shown as a diff the person accepts or rejects.
pub struct Proposal {
    pub edit: FileEdit,
    pub stand: Stand,
}

pub struct Turn {
    pub activity: Option<Activity>,
    /// Tells a turn apart when the list changes under an answer that is still on its way.
    pub uid: u64,
    pub edits: Vec<Proposal>,
    pub role: Who,
    /// What the panel shows.
    pub shown: String,
    /// What was sent (a task turn carries the code).
    pub sent: String,
    pub target: Option<Target>,
}

#[derive(Default)]
pub struct AiPanel {
    pub turns: Vec<Turn>,
    pub input: String,
    pub with_selection: bool,
    pub busy: bool,
    /// The answer that is awaited; older answers are dropped.
    pub serial: u64,
    /// Keys that could not go to a keyring, kept for this session only.
    pub session_keys: HashMap<Provider, String>,
    pub focus: bool,
    pub scroll_down: bool,
    /// Set to make the work in progress stop.
    pub stop: Arc<AtomicBool>,
    /// The provider cannot call tools (or there is no folder): answers are plain text, with
    /// changes proposed as cards.
    pub plain: bool,
    /// The code the plain answer is about, so its replacement can be applied.
    pub target: Option<Target>,
    next_uid: u64,
}

impl AiPanel {
    fn fresh_uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }
}

pub enum AiMsg {
    /// Something the assistant said or did.
    Agent {
        serial: u64,
        event: Event,
    },
    /// The assistant needs a yes or a no.
    Ask {
        serial: u64,
        ask: Ask,
        reply: Sender<bool>,
    },
    /// The work ended.
    Ended {
        serial: u64,
        result: Result<Finish, String>,
    },
    /// Whether a key is saved for the provider.
    HasKey(Provider, bool),
    /// A key was kept, or why not.
    KeyStored(Provider, String, Result<(), String>),
    KeyRemoved(Provider, Result<(), String>),
    /// A file the assistant proposed was written, or why not.
    Created {
        uid: u64,
        index: usize,
        path: PathBuf,
        result: Result<(), String>,
    },
}

fn config(app: &App) -> Config {
    let provider = Provider::from_id(&app.settings.ai_provider);
    Config {
        provider,
        model: if app.settings.ai_model.trim().is_empty() {
            provider.default_model().to_owned()
        } else {
            app.settings.ai_model.clone()
        },
        base_url: app.settings.ai_base_url.clone(),
    }
}

fn spawn(app: &App, work: impl FnOnce() -> AiMsg + Send + 'static) {
    let tx = app.sender();
    let ctx = app.egui_ctx().clone();
    let _ = std::thread::Builder::new()
        .name("codigo-ai".into())
        .spawn(move || {
            let _ = tx.send(Msg::Ai(work()));
            ctx.request_repaint();
        });
}

pub fn show(app: &mut App) {
    app.sidebar_visible = true;
    app.panel = Panel::Assistant;
    app.ai.focus = true;
}

/// Ask for a job on the selection (or the whole file when nothing is selected).
pub fn task(app: &mut App, task: Task) {
    let Some(tab) = app.tabs.get(app.active) else {
        app.toast(tr("Open a file first."));
        return;
    };
    let buffer = tab.doc.buffer();
    let sel = buffer.primary();
    let range = if sel.start() == sel.end() {
        0..buffer.len_chars()
    } else {
        sel.start()..sel.end()
    };
    if range.is_empty() {
        app.toast(tr("There is no code to ask about."));
        return;
    }
    let code = buffer.slice(range.clone());
    let file = tab
        .doc
        .file_name()
        .unwrap_or_else(|| tr("Untitled").to_owned());
    let language = tab.doc.language().id;
    let target = Target {
        doc: tab.doc.id(),
        range,
        revision: buffer.revision(),
        file: file.clone(),
    };
    let verb = match task {
        Task::Explain => tr("Explain"),
        Task::Fix => tr("Fix"),
        Task::Refactor => tr("Refactor"),
        Task::Document => tr("Document"),
        Task::Test => tr("Write tests for"),
    };
    let shown = format!("{verb} {file}");
    let sent = prompts::ask(task, &file, language, &code);
    show(app);
    let gathered = gather(app, &file);
    send(app, shown, sent, Some(target), gathered);
}

/// What the person typed in the panel, with the selected code when they ticked the box.
fn ask_from_input(app: &mut App) {
    let typed = app.ai.input.trim().to_owned();
    if typed.is_empty() || app.ai.busy {
        return;
    }
    let mut sent = typed.clone();
    let mut target = None;
    if app.ai.with_selection {
        if let Some(tab) = app.tabs.get(app.active) {
            let b = tab.doc.buffer();
            let sel = b.primary();
            if sel.start() != sel.end() {
                let code = b.slice(sel.start()..sel.end());
                let file = tab.doc.file_name().unwrap_or_default();
                sent = format!(
                    "{typed}\n\nFile: {file}\n\n{}",
                    prompts::fenced(tab.doc.language().id, &code)
                );
                target = Some(Target {
                    doc: tab.doc.id(),
                    range: sel.start()..sel.end(),
                    revision: b.revision(),
                    file,
                });
            }
        }
    }
    app.ai.input.clear();
    let gathered = gather(app, &typed);
    send(app, typed, sent, target, gathered);
}

/// What the assistant is told about the project, built on the UI thread from what is open now.
struct Gathered {
    context: Context,
    /// Mentioned files that are not open: read from disk off the UI thread.
    from_disk: Vec<(String, PathBuf)>,
}

/// The longest file name or path kept in the context line.
const OPEN_TABS: usize = 20;

fn gather(app: &App, typed: &str) -> Option<Gathered> {
    if !app.settings.ai_context {
        return None;
    }
    let root = app.project.as_ref().map(|p| p.root.clone());
    let files: Vec<String> = app
        .files
        .as_ref()
        .map(|(_, f)| f.as_ref().clone())
        .unwrap_or_default();
    let relative = |path: &std::path::Path| -> String {
        root.as_ref()
            .and_then(|r| path.strip_prefix(r).ok())
            .map_or_else(
                || path.display().to_string(),
                |p| p.to_string_lossy().replace('\\', "/"),
            )
    };
    let active = app.tabs.get(app.active).map(|tab| {
        let b = tab.doc.buffer();
        let sel = b.primary();
        let len = b.len_chars();
        // A huge file goes as the stretch around the caret, not whole.
        let (text, base) = if len <= 400_000 {
            (b.slice(0..len), 0)
        } else {
            let lo = sel.head.saturating_sub(20_000);
            (b.slice(lo..(sel.head + 20_000).min(len)), lo)
        };
        let selection = (sel.start() != sel.end() && sel.end() - sel.start() <= 40_000)
            .then(|| (b.line_of(sel.start()) + 1, b.slice(sel.start()..sel.end())));
        Active {
            path: tab
                .doc
                .path()
                .map_or_else(|| tab.doc.file_name().unwrap_or_default(), relative),
            language: tab.doc.language().id.to_owned(),
            text,
            cursor_line: b.line_of(sel.head) - if base == 0 { 0 } else { b.line_of(base) } + 1,
            selection,
        }
    });
    let open: Vec<String> = app
        .tabs
        .iter()
        .take(OPEN_TABS)
        .filter_map(|t| t.doc.file_name())
        .collect();
    let mut attached = Vec::new();
    let mut from_disk = Vec::new();
    if let Some(root) = &root {
        for rel in context::mentions(typed, &files) {
            let abs = root.join(&rel);
            match app
                .tabs
                .iter()
                .find(|t| t.doc.path() == Some(abs.as_path()))
            {
                Some(tab) => {
                    let b = tab.doc.buffer();
                    attached.push((rel, b.slice(0..b.len_chars())));
                }
                None => from_disk.push((rel, abs)),
            }
        }
    }
    Some(Gathered {
        context: Context {
            project: root
                .as_ref()
                .and_then(|r| r.file_name())
                .map(|n| n.to_string_lossy().into_owned()),
            files,
            open,
            active,
            attached,
        },
        from_disk,
    })
}

/// A line saying what the next question will carry, so nothing is sent by surprise.
fn context_line(app: &App) -> String {
    if !app.settings.ai_context {
        return tr("Only what you type is sent.").to_owned();
    }
    let mut parts = Vec::new();
    if let Some(tab) = app.tabs.get(app.active) {
        parts.push(
            tab.doc
                .file_name()
                .unwrap_or_else(|| tr("Untitled").to_owned()),
        );
        let sel = tab.doc.buffer().primary();
        if sel.start() != sel.end() {
            parts.push(tr("the selection").to_owned());
        }
    }
    if app.files.is_some() {
        parts.push(tr("the project's file list").to_owned());
    }
    if parts.is_empty() {
        return tr("Open a file and the assistant can see it.").to_owned();
    }
    trf("The assistant sees: {}.", &[&parts.join(" · ")])
}

/// What the window does for a run of the assistant: it forwards what happens to the interface
/// and waits for the person's answer to a question.
struct Bridge {
    tx: Sender<Msg>,
    ctx: egui::Context,
    serial: u64,
    stop: Arc<AtomicBool>,
}

impl Bridge {
    fn post(&self, msg: AiMsg) -> bool {
        let sent = self.tx.send(Msg::Ai(msg)).is_ok();
        self.ctx.request_repaint();
        sent
    }
}

impl Host for Bridge {
    fn event(&self, event: Event) {
        self.post(AiMsg::Agent {
            serial: self.serial,
            event,
        });
    }

    fn approve(&self, ask: &Ask) -> bool {
        let (reply, answer) = mpsc::channel();
        if !self.post(AiMsg::Ask {
            serial: self.serial,
            ask: ask.clone(),
            reply,
        }) {
            return false;
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(100)) {
                Ok(allowed) => return allowed,
                Err(RecvTimeoutError::Timeout) if !self.stopped() => {}
                Err(_) => return false,
            }
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Open files with changes that are not saved: the assistant reads them as they are in the editor
/// and never writes over them.
fn unsaved(app: &App) -> HashMap<PathBuf, String> {
    app.tabs
        .iter()
        .filter(|t| t.doc.is_dirty())
        .filter_map(|t| {
            let b = t.doc.buffer();
            (b.len_chars() <= 2_000_000)
                .then(|| Some((t.doc.path()?.to_path_buf(), b.slice(0..b.len_chars()))))?
        })
        .take(20)
        .collect()
}

fn send(
    app: &mut App,
    shown: String,
    sent: String,
    target: Option<Target>,
    gathered: Option<Gathered>,
) {
    if app.ai.busy {
        app.toast(tr("The assistant is still answering."));
        return;
    }
    let cfg = config(app);
    let uid = app.ai.fresh_uid();
    app.ai.turns.push(Turn {
        activity: None,
        uid,
        edits: Vec::new(),
        role: Who::User,
        shown,
        sent,
        target: target.clone(),
    });
    app.ai.busy = true;
    app.ai.serial += 1;
    app.ai.scroll_down = true;
    let root = app.project.as_ref().map(|p| p.root.clone());
    app.ai.plain = root.is_none();
    app.ai.target = target;
    app.ai.stop = Arc::new(AtomicBool::new(false));
    let bridge = Bridge {
        tx: app.sender(),
        ctx: app.egui_ctx().clone(),
        serial: app.ai.serial,
        stop: app.ai.stop.clone(),
    };
    let skip = app.ai.turns.len().saturating_sub(HISTORY_TURNS);
    let messages: Vec<Message> = app
        .ai
        .turns
        .iter()
        .skip(skip)
        .filter(|t| matches!(t.role, Who::User | Who::Assistant))
        .map(|t| match t.role {
            Who::User => Message::user(t.sent.clone()),
            _ => Message::assistant(t.sent.clone()),
        })
        .collect();
    let session_key = app.ai.session_keys.get(&cfg.provider).cloned();
    let approval = Approval::from_id(&app.settings.ai_approval);
    let unsaved = unsaved(app);
    let _ = std::thread::Builder::new()
        .name("codigo-ai".into())
        .spawn(move || {
            let serial = bridge.serial;
            let key = if cfg.provider.needs_key() {
                session_key.or_else(|| codigo_ai::secret::load(cfg.provider))
            } else {
                None
            };
            let (mut tools_system, mut plain_system) =
                (prompts::AGENT_SYSTEM.to_owned(), prompts::SYSTEM.to_owned());
            if let Some(mut g) = gathered {
                for (rel, abs) in g.from_disk {
                    if let Ok(text) = std::fs::read_to_string(&abs) {
                        g.context.attached.push((rel, text));
                    }
                }
                let ctx = g.context.render();
                if !ctx.is_empty() {
                    tools_system = format!("{tools_system}\n\n{ctx}");
                    plain_system = format!("{plain_system}\n\n{ctx}");
                }
            }
            let result = if cfg.provider.needs_key() && key.is_none() {
                Err(tr("Add your API key in the assistant settings first.").to_owned())
            } else {
                agent::run(
                    &Job {
                        config: &cfg,
                        key: key.as_deref(),
                        system: &tools_system,
                        plain_system: &plain_system,
                        messages: &messages,
                        root,
                        unsaved,
                        approval,
                    },
                    &bridge,
                )
                .map_err(|e| e.to_string())
            };
            bridge.post(AiMsg::Ended { serial, result });
        });
}

/// Stop the work in progress: what is running is cut short and whatever it still sends is ignored.
fn stop_run(app: &mut App) {
    app.ai.stop.store(true, Ordering::Relaxed);
    app.ai.busy = false;
    app.ai.serial += 1;
    for turn in app.ai.turns.iter_mut() {
        if let Some(a) = turn.activity.as_mut() {
            if matches!(a.going, Going::Running | Going::Asking) {
                a.going = Going::Denied;
                a.summary = tr("stopped").to_owned();
                a.reply = None;
            }
        }
    }
}

fn push_turn(
    app: &mut App,
    role: Who,
    shown: String,
    edits: Vec<Proposal>,
    target: Option<Target>,
) {
    let uid = app.ai.fresh_uid();
    app.ai.turns.push(Turn {
        activity: None,
        uid,
        edits,
        role,
        sent: shown.clone(),
        shown,
        target,
    });
    app.ai.scroll_down = true;
}

fn activity_mut<'a>(app: &'a mut App, call: &str) -> Option<&'a mut Activity> {
    app.ai
        .turns
        .iter_mut()
        .rev()
        .filter_map(|t| t.activity.as_mut())
        .find(|a| a.call == call)
}

pub fn on_msg(app: &mut App, msg: AiMsg) {
    match msg {
        AiMsg::Agent { serial, event } => {
            if serial != app.ai.serial {
                return;
            }
            match event {
                Event::NoTools => app.ai.plain = true,
                Event::Say(text) => {
                    if app.ai.plain {
                        // A model without tools proposes changes as blocks, which become cards.
                        let proposals: Vec<Proposal> = edits::parse(&text)
                            .into_iter()
                            .map(|edit| Proposal {
                                edit,
                                stand: Stand::Pending,
                            })
                            .collect();
                        let shown = if proposals.is_empty() {
                            crate::markdown::normalize(&text)
                        } else {
                            edits::strip(&text)
                        };
                        let target = app.ai.target.clone();
                        push_turn(app, Who::Assistant, shown, proposals, target);
                        if let Some(t) = app.ai.turns.last_mut() {
                            t.sent = text;
                        }
                    } else {
                        push_turn(
                            app,
                            Who::Assistant,
                            crate::markdown::normalize(&text),
                            Vec::new(),
                            None,
                        );
                    }
                }
                Event::Start { id, kind, title } => {
                    push_turn(app, Who::Activity, String::new(), Vec::new(), None);
                    if let Some(t) = app.ai.turns.last_mut() {
                        t.activity = Some(Activity {
                            call: id,
                            kind,
                            title,
                            going: Going::Running,
                            summary: String::new(),
                            output: String::new(),
                            diff: None,
                            reason: None,
                            reply: None,
                        });
                    }
                }
                Event::Finish {
                    id,
                    ok,
                    summary,
                    output,
                    diff,
                } => {
                    if let Some(a) = activity_mut(app, &id) {
                        a.going = match (ok, summary.as_str()) {
                            (true, _) => Going::Done,
                            (false, "not allowed") => Going::Denied,
                            (false, _) => Going::Failed,
                        };
                        a.summary = if summary == "not allowed" {
                            tr("not allowed").to_owned()
                        } else {
                            summary
                        };
                        a.output = output;
                        a.diff = diff;
                        a.reply = None;
                    }
                    app.ai.scroll_down = true;
                }
            }
        }
        AiMsg::Ask { serial, ask, reply } => {
            // An answer nobody is waiting for is dropped, which the worker reads as a no.
            if serial != app.ai.serial {
                return;
            }
            if let Some(a) = activity_mut(app, &ask.id) {
                a.going = Going::Asking;
                a.reason = ask.reason;
                a.reply = Some(reply);
            }
            app.ai.scroll_down = true;
            app.egui_ctx().request_repaint();
        }
        AiMsg::Ended { serial, result } => {
            if serial != app.ai.serial {
                return;
            }
            app.ai.busy = false;
            match result {
                Ok(Finish::OutOfSteps) => push_turn(
                    app,
                    Who::Problem,
                    tr("I stopped after many steps. Say “continue” and I will keep going.")
                        .to_owned(),
                    Vec::new(),
                    None,
                ),
                Ok(Finish::Done | Finish::Stopped) => {}
                Err(e) => push_turn(app, Who::Problem, e, Vec::new(), None),
            }
        }
        AiMsg::HasKey(provider, has) => {
            if let Overlay::AiSettings(s) = &mut app.overlay {
                if s.provider == provider {
                    s.has_key = Some(has);
                }
            }
        }
        AiMsg::KeyStored(provider, key, result) => {
            if let Overlay::AiSettings(s) = &mut app.overlay {
                s.key_input.clear();
                s.has_key = Some(true);
            }
            match result {
                Ok(()) => app.toast(tr("Key saved in the system keyring.")),
                Err(_) => {
                    app.ai.session_keys.insert(provider, key);
                    app.toast(tr(
                        "No keyring is available: the key is kept until Código closes.",
                    ));
                }
            }
        }
        AiMsg::Created {
            uid,
            index,
            path,
            result,
        } => {
            let stand = match result {
                Ok(()) => {
                    app.open_path(&path, None, true);
                    Stand::Applied
                }
                Err(e) => Stand::Failed(e),
            };
            if let Some(p) = app
                .ai
                .turns
                .iter_mut()
                .find(|t| t.uid == uid)
                .and_then(|t| t.edits.get_mut(index))
            {
                p.stand = stand;
            }
        }
        AiMsg::KeyRemoved(provider, result) => {
            app.ai.session_keys.remove(&provider);
            if let Overlay::AiSettings(s) = &mut app.overlay {
                s.has_key = Some(false);
            }
            match result {
                Ok(()) => app.toast(tr("Key removed.")),
                Err(e) => app.toast(e),
            }
        }
    }
}

/// Put the answer's code where the code it was asked about was.
fn apply(app: &mut App, turn: usize) {
    let Some((code, target)) = app
        .ai
        .turns
        .get(turn)
        .and_then(|t| Some((prompts::first_code_block(&t.sent)?, t.target.clone()?)))
    else {
        return;
    };
    let Some(tab) = app.tabs.iter_mut().find(|t| t.doc.id() == target.doc) else {
        app.toast(tr("That file is closed."));
        return;
    };
    if tab.doc.buffer().revision() != target.revision {
        app.toast(tr(
            "The file changed since you asked. Ask again to get an up-to-date answer.",
        ));
        return;
    }
    let old = tab.doc.buffer().slice(target.range.clone());
    let mut code = code;
    if old.ends_with('\n') && !code.ends_with('\n') {
        code.push('\n');
    }
    let mut done = false;
    tab.doc.apply(
        |b| match b.apply_edits(vec![Edit::new(target.range.clone(), code)]) {
            Some(changes) => {
                done = true;
                changes
            }
            None => Vec::new(),
        },
    );
    // The answer was applied against this text: it cannot be applied twice.
    if let Some(t) = app.ai.turns.get_mut(turn) {
        t.target = None;
    }
    app.toast(if done {
        tr("Applied. Undo brings the old code back.")
    } else {
        tr("The change could not be applied.")
    });
}

/// Put one proposed change into the project. Edits go through the open document, so Undo takes
/// them back and nothing is saved until the person saves; a new file is written off the UI thread.
fn apply_proposal(app: &mut App, turn: usize, index: usize) {
    let Some((uid, edit)) = app
        .ai
        .turns
        .get(turn)
        .and_then(|t| Some((t.uid, t.edits.get(index)?.edit.clone())))
    else {
        return;
    };
    let result = place(app, uid, index, &edit);
    if let Some(stand) = result {
        if let Some(p) = app
            .ai
            .turns
            .get_mut(turn)
            .and_then(|t| t.edits.get_mut(index))
        {
            p.stand = stand;
        }
    }
}

/// `None` while a write is on its way; otherwise how the change ended.
fn place(app: &mut App, uid: u64, index: usize, edit: &FileEdit) -> Option<Stand> {
    let Some(root) = app.project.as_ref().map(|p| p.root.clone()) else {
        return Some(Stand::Failed(tr("Open a folder first.").to_owned()));
    };
    let Some(rel) = edits::safe_relative(&edit.path) else {
        return Some(Stand::Failed(
            tr("That path is outside the project.").to_owned(),
        ));
    };
    let abs = root.join(&rel);
    match &edit.change {
        Change::Create { content } => {
            if abs.exists() {
                return Some(Stand::Failed(tr("That file already exists.").to_owned()));
            }
            let content = content.clone();
            let path = abs.clone();
            spawn(app, move || {
                let result = path
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&path, content))
                    .map_err(|e| e.to_string());
                AiMsg::Created {
                    uid,
                    index,
                    path,
                    result,
                }
            });
            None
        }
        Change::Replace { search, replace } => {
            Some(replace_in_open_file(app, &abs, search, replace))
        }
    }
}

fn replace_in_open_file(
    app: &mut App,
    abs: &std::path::Path,
    search: &str,
    replace: &str,
) -> Stand {
    if !abs.is_file() {
        return Stand::Failed(tr("That file does not exist.").to_owned());
    }
    if !app.tabs.iter().any(|t| t.doc.path() == Some(abs)) {
        app.open_path(abs, None, false);
    }
    let Some(i) = app.tabs.iter().position(|t| t.doc.path() == Some(abs)) else {
        return Stand::Failed(tr("The file is still opening. Try again in a moment.").to_owned());
    };
    let Some(tab) = app.tabs.get_mut(i) else {
        return Stand::Failed(tr("That file is closed.").to_owned());
    };
    let text = tab.doc.buffer().slice(0..tab.doc.buffer().len_chars());
    let bytes = match edits::locate(&text, search) {
        Ok(r) => r,
        Err(Locate::Missing) => {
            return Stand::Failed(
                tr("The text to replace is not in the file any more. Ask again.").to_owned(),
            )
        }
        Err(Locate::Ambiguous(n)) => {
            return Stand::Failed(trf(
                "The text to replace is in the file {} times, so it is not clear which one.",
                &[&n.to_string()],
            ))
        }
        Err(Locate::Empty) => {
            return Stand::Failed(tr("The change has no text to replace.").to_owned())
        }
    };
    let (Some(before), Some(inside)) = (text.get(..bytes.start), text.get(bytes.clone())) else {
        return Stand::Failed(tr("The change could not be applied.").to_owned());
    };
    let start = before.chars().count();
    let range = start..start + inside.chars().count();
    let mut done = false;
    tab.doc.apply(
        |b| match b.apply_edits(vec![Edit::new(range.clone(), replace.to_owned())]) {
            Some(changes) => {
                done = true;
                changes
            }
            None => Vec::new(),
        },
    );
    if !done {
        return Stand::Failed(tr("The change could not be applied.").to_owned());
    }
    let line = tab.doc.buffer().line_of(start);
    app.open_path(abs, Some(line), true);
    Stand::Applied
}

#[derive(Clone, Copy)]
enum CardAct {
    Apply,
    Reject,
}

/// The most lines of a diff drawn in a card before it scrolls.
const CARD_LINES: usize = 18;

/// One proposed change as a card: the file, the lines taken out and put in, and its buttons.
fn proposal_card(ui: &mut Ui, look: &Look, proposal: &Proposal) -> Option<CardAct> {
    let p = look.palette;
    let mut act = None;
    ui.add_space(4.0);
    egui::Frame::NONE
        .fill(color(p.surface_raised))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            let (what, removed, added) = match &proposal.edit.change {
                Change::Replace { search, replace } => {
                    let (r, a) = edits::diff_lines(search, replace);
                    (tr("Change"), r, a)
                }
                Change::Create { content } => {
                    let (_, a) = edits::diff_lines("", content);
                    (tr("New file"), Vec::new(), a)
                }
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(what)
                        .size(font_size::SMALL)
                        .color(color(p.text_secondary)),
                );
                ui.label(
                    RichText::new(&proposal.edit.path)
                        .font(FontId::monospace(font_size::SMALL))
                        .strong()
                        .color(color(p.text_primary)),
                );
            });
            diff_block(ui, look, &proposal.edit.path, &removed, &added);
            ui.add_space(2.0);
            match &proposal.stand {
                Stand::Pending => {
                    ui.horizontal_wrapped(|ui| {
                        if crate::widgets::primary_button(ui, look, tr("Apply"), true).clicked() {
                            act = Some(CardAct::Apply);
                        }
                        if crate::widgets::secondary_button(ui, look, tr("Reject"), true).clicked()
                        {
                            act = Some(CardAct::Reject);
                        }
                    });
                }
                Stand::Applied => {
                    ui.label(
                        RichText::new(tr("Applied. Undo brings the old code back."))
                            .size(font_size::SMALL)
                            .color(color(p.status_success_fg)),
                    );
                }
                Stand::Rejected => {
                    ui.label(
                        RichText::new(tr("Rejected"))
                            .size(font_size::SMALL)
                            .color(color(p.text_tertiary)),
                    );
                }
                Stand::Failed(why) => {
                    ui.add(
                        egui::Label::new(
                            RichText::new(why)
                                .size(font_size::SMALL)
                                .color(color(p.status_danger_fg)),
                        )
                        .wrap(),
                    );
                }
            }
        });
    act
}

/// The lines a change takes out and puts in, drawn as a diff.
fn diff_block(ui: &mut Ui, look: &Look, salt: &str, removed: &[String], added: &[String]) {
    let p = look.palette;
    ScrollArea::vertical()
        .id_salt(("ai-diff", salt, removed.len(), added.len()))
        .max_height(CARD_LINES as f32 * 15.0)
        .auto_shrink([true, true])
        .show(ui, |ui| {
            for (mark, lines, ink) in [
                ("−", removed, p.status_danger_fg),
                ("+", added, p.status_success_fg),
            ] {
                for line in lines.iter().take(200) {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{mark} {line}"))
                                .font(FontId::monospace(font_size::SMALL))
                                .color(color(ink)),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            }
        });
}

fn verb(kind: Kind, going: Going) -> &'static str {
    let now = matches!(going, Going::Running | Going::Asking);
    match (kind, now) {
        (Kind::Read, true) => tr("Reading"),
        (Kind::Read, false) => tr("Read"),
        (Kind::List, true) => tr("Listing"),
        (Kind::List, false) => tr("Listed"),
        (Kind::Search, true) => tr("Searching"),
        (Kind::Search, false) => tr("Searched"),
        (Kind::Edit, true) => tr("Editing"),
        (Kind::Edit, false) => tr("Edited"),
        (Kind::Write, true) => tr("Writing"),
        (Kind::Write, false) => tr("Wrote"),
        (Kind::Run, true) => tr("Running"),
        (Kind::Run, false) => tr("Ran"),
        (Kind::Unknown, _) => tr("Used"),
    }
}

fn icon_for(kind: Kind) -> &'static str {
    match kind {
        Kind::Run => "terminal",
        Kind::Search => "search",
        Kind::List => "folder",
        _ => "file",
    }
}

/// The longest output shown under a step.
const OUTPUT_SHOWN: usize = 4_000;

/// One step of the assistant's work as a line: what it did, to what, and how it went. A click
/// opens the change or the output. A step waiting for a yes or a no shows its buttons.
/// `Some(true)` is yes, `Some(false)` is no.
fn activity_row(ui: &mut Ui, look: &Look, uid: u64, a: &Activity) -> Option<bool> {
    let p = look.palette;
    let mut answer = None;
    let ink = match a.going {
        Going::Failed => color(p.status_danger_fg),
        Going::Asking => color(p.accent_text),
        Going::Denied => color(p.text_tertiary),
        Going::Running | Going::Done => color(p.text_secondary),
    };
    let id = ui.make_persistent_id(("ai-activity", uid));
    let has_body = a.diff.is_some() || !a.output.trim().is_empty() || a.kind == Kind::Run;
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    ui.add_space(2.0);
    let frame = if a.going == Going::Asking {
        egui::Frame::NONE
            .fill(color(p.surface_raised))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(8))
    } else {
        egui::Frame::NONE
    };
    frame.show(ui, |ui| {
        let row = ui
            .horizontal(|ui| {
                crate::widgets::icon(ui, icon_for(a.kind), 14.0, ink);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if has_body && a.going != Going::Asking {
                        crate::widgets::icon(
                            ui,
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            12.0,
                            color(p.text_tertiary),
                        );
                    }
                    if !a.summary.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&a.summary).size(font_size::SMALL).color(ink),
                            )
                            .selectable(false),
                        );
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(verb(a.kind, a.going))
                                    .size(font_size::SMALL)
                                    .color(ink),
                            )
                            .selectable(false),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(a.title.lines().next().unwrap_or(""))
                                    .font(FontId::monospace(font_size::SMALL))
                                    .strong()
                                    .color(color(p.text_primary)),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    });
                });
            })
            .response;
        if has_body && a.going != Going::Asking {
            let click = ui
                .interact(row.rect, id.with("click"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if click.clicked() {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
        }
        if a.going == Going::Asking {
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(match a.reason {
                        Some(why) => trf("The assistant asks first. {}", &[tr(why)]),
                        None => tr("The assistant asks before doing this.").to_owned(),
                    })
                    .size(font_size::SMALL)
                    .color(color(p.text_secondary)),
                )
                .wrap(),
            );
            if a.kind == Kind::Run {
                ui.add(
                    egui::Label::new(
                        RichText::new(&a.title)
                            .font(FontId::monospace(font_size::SMALL))
                            .color(color(p.text_primary)),
                    )
                    .wrap(),
                );
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if crate::widgets::primary_button(ui, look, tr("Allow"), true).clicked() {
                    answer = Some(true);
                }
                if crate::widgets::secondary_button(ui, look, tr("Don't allow"), true).clicked() {
                    answer = Some(false);
                }
            });
        } else if open && has_body {
            ui.add_space(2.0);
            if a.kind == Kind::Run {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("$ {}", a.title))
                            .font(FontId::monospace(font_size::SMALL))
                            .color(color(p.text_secondary)),
                    )
                    .wrap(),
                );
            }
            if let Some(d) = &a.diff {
                diff_block(ui, look, &a.title, &d.removed, &d.added);
            } else if !a.output.trim().is_empty() {
                let shown = prompts::clip(&a.output, OUTPUT_SHOWN);
                ScrollArea::vertical()
                    .id_salt(("ai-output", uid))
                    .max_height(CARD_LINES as f32 * 15.0)
                    .auto_shrink([true, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(shown)
                                    .font(FontId::monospace(font_size::SMALL))
                                    .color(color(p.text_secondary)),
                            )
                            .wrap_mode(egui::TextWrapMode::Extend),
                        );
                    });
            }
        }
    });
    answer
}

pub struct Outcome {}

pub fn panel(ui: &mut Ui, app: &mut App, look: &Look) -> Outcome {
    let p = look.palette;
    let cfg = config(app);
    // The buttons take the right edge first; the model name gets what is left and is cut short
    // with "…" rather than running under them in a narrow sidebar.
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if crate::widgets::small_icon_button(
                ui,
                look,
                "settings",
                tr("Assistant settings"),
                false,
            )
            .clicked()
            {
                open_settings(app);
            }
            if !app.ai.turns.is_empty()
                && crate::widgets::small_icon_button(
                    ui,
                    look,
                    "trash",
                    tr("Clear the conversation"),
                    false,
                )
                .clicked()
            {
                stop_run(app);
                app.ai.turns.clear();
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let model = cfg.model.trim();
                let model = if model.is_empty() { "—" } else { model };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{} · {}", cfg.provider.name(), model))
                            .size(font_size::SMALL)
                            .color(color(p.text_secondary)),
                    )
                    .truncate(),
                );
            });
        });
    });
    ui.add_space(4.0);
    // Narrower than the usual sidebar the notes under the box wrap onto more lines.
    let input_height = if ui.available_width() < 230.0 {
        190.0
    } else {
        170.0
    };
    let height = (ui.available_height() - input_height).max(80.0);
    let mut apply_turn: Option<usize> = None;
    let mut copy: Option<String> = None;
    let mut card_act: Option<(usize, usize, CardAct)> = None;
    let mut reply: Option<(usize, bool)> = None;
    ScrollArea::vertical()
        .id_salt("ai-turns")
        .max_height(height)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if app.ai.turns.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(
                            "Tell the assistant what to do and it gets on with it: it reads your project, edits files and runs commands. It asks first only when something is risky. Mention a file with @name. Nothing is sent until you ask.",
                        ))
                        .size(font_size::SMALL)
                        .color(color(p.text_secondary)),
                    )
                    .wrap(),
                );
            }
            for (i, turn) in app.ai.turns.iter().enumerate() {
                if let Some(activity) = &turn.activity {
                    if let Some(yes) = activity_row(ui, look, turn.uid, activity) {
                        reply = Some((i, yes));
                    }
                    continue;
                }
                ui.add_space(6.0);
                let (who, tint) = match turn.role {
                    Who::User => (tr("You"), color(p.text_secondary)),
                    Who::Assistant => (tr("Assistant"), color(p.accent_text)),
                    Who::Problem => (tr("Problem"), color(p.status_danger_fg)),
                    Who::Activity => continue,
                };
                // The name once, at the start of the assistant's turn of speaking, not before
                // every step it takes.
                let continued = turn.role == Who::Assistant
                    && i.checked_sub(1)
                        .and_then(|n| app.ai.turns.get(n))
                        .is_some_and(|t| t.role == Who::Assistant);
                if !continued {
                    ui.label(RichText::new(who).strong().size(font_size::SMALL).color(tint));
                }
                match turn.role {
                    Who::Assistant => crate::markdown::show(ui, look, &turn.shown),
                    Who::Problem => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&turn.shown).color(color(p.status_danger_fg)),
                            )
                            .wrap(),
                        );
                    }
                    _ => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&turn.shown).color(color(p.text_primary)),
                            )
                            .wrap(),
                        );
                    }
                }
                if turn.role == Who::Assistant {
                    for (n, proposal) in turn.edits.iter().enumerate() {
                        if let Some(act) = proposal_card(ui, look, proposal) {
                            card_act = Some((i, n, act));
                        }
                    }
                    let pending = turn
                        .edits
                        .iter()
                        .filter(|p| p.stand == Stand::Pending)
                        .count();
                    if pending > 1
                        && ui
                            .small_button(trf("Apply all {} changes", &[&pending.to_string()]))
                            .clicked()
                    {
                        card_act = Some((i, usize::MAX, CardAct::Apply));
                    }
                    if turn.edits.is_empty() {
                        if let Some(code) = prompts::first_code_block(&turn.sent) {
                            ui.horizontal(|ui| {
                                if let Some(t) = &turn.target {
                                    if ui.small_button(trf("Apply to {}", &[&t.file])).clicked() {
                                        apply_turn = Some(i);
                                    }
                                }
                                if ui.small_button(tr("Copy the code")).clicked() {
                                    copy = Some(code);
                                }
                            });
                        }
                    }
                }
            }
            if app.ai.busy {
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Working…")).color(color(p.text_secondary)));
            }
        });
    if let Some((i, yes)) = reply {
        if let Some(a) = app.ai.turns.get_mut(i).and_then(|t| t.activity.as_mut()) {
            if let Some(tx) = a.reply.take() {
                let _ = tx.send(yes);
            }
            a.going = if yes { Going::Running } else { Going::Denied };
        }
    }
    if let Some(i) = apply_turn {
        apply(app, i);
    }
    if let Some((turn, index, act)) = card_act {
        let indexes: Vec<usize> = if index == usize::MAX {
            app.ai.turns.get(turn).map_or_else(Vec::new, |t| {
                (0..t.edits.len())
                    .filter(|n| t.edits.get(*n).is_some_and(|p| p.stand == Stand::Pending))
                    .collect()
            })
        } else {
            vec![index]
        };
        for n in indexes {
            match act {
                CardAct::Apply => apply_proposal(app, turn, n),
                CardAct::Reject => {
                    if let Some(p) = app.ai.turns.get_mut(turn).and_then(|t| t.edits.get_mut(n)) {
                        p.stand = Stand::Rejected;
                    }
                }
            }
        }
    }
    if let Some(code) = copy {
        app.egui_ctx().copy_text(code);
        app.toast(tr("Copied."));
    }
    ui.add_space(6.0);
    let mut send_now = false;
    let response = cr::field_frame(look)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut app.ai.input)
                    .frame(egui::Frame::NONE)
                    .hint_text(tr("Ask the assistant…"))
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .font(FontId::proportional(font_size::BODY)),
            )
        })
        .inner;
    if app.ai.focus {
        response.request_focus();
        app.ai.focus = false;
    }
    if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command)
    {
        send_now = true;
    }
    if !app.settings.ai_context {
        ui.checkbox(&mut app.ai.with_selection, tr("Include the selected code"));
    }
    ui.label(
        RichText::new(context_line(app))
            .size(font_size::SMALL)
            .color(color(p.text_secondary)),
    );
    ui.horizontal(|ui| {
        if app.ai.busy {
            if crate::widgets::secondary_button(ui, look, tr("Stop"), true).clicked() {
                stop_run(app);
            }
        } else {
            let ready = !app.ai.input.trim().is_empty();
            if crate::widgets::primary_button(ui, look, tr("Send"), ready).clicked() {
                send_now = true;
            }
        }
    });
    if cfg.provider != Provider::Ollama {
        ui.label(
            RichText::new(if app.settings.ai_context {
                trf(
                    "What is listed above goes to {} with your question.",
                    &[cfg.provider.name()],
                )
            } else {
                trf("Your question goes to {}.", &[cfg.provider.name()])
            })
            .size(font_size::SMALL)
            .color(color(p.text_tertiary)),
        );
    }
    if send_now {
        ask_from_input(app);
    }
    Outcome {}
}

// --- Settings ---------------------------------------------------------------------------------

pub struct AiSettings {
    pub provider: Provider,
    pub model: String,
    pub base_url: String,
    pub key_input: String,
    /// Whether the keyring holds a key for the provider; `None` while it is being asked.
    pub has_key: Option<bool>,
}

pub fn open_settings(app: &mut App) {
    let cfg = config(app);
    app.overlay = Overlay::AiSettings(AiSettings {
        provider: cfg.provider,
        model: app.settings.ai_model.clone(),
        base_url: app.settings.ai_base_url.clone(),
        key_input: String::new(),
        has_key: None,
    });
    ask_has_key(app, cfg.provider);
}

fn ask_has_key(app: &App, provider: Provider) {
    spawn(app, move || {
        AiMsg::HasKey(provider, codigo_ai::secret::load(provider).is_some())
    });
}

pub fn settings_overlay(
    ctx: &egui::Context,
    app: &mut App,
    look: &Look,
    mut state: AiSettings,
) -> Shown {
    let p = look.palette;
    let mut closed = false;
    let mut save_key = false;
    let mut remove_key = false;
    let mut switched: Option<Provider> = None;
    let dismissed = modal(ctx, look, "ai-settings", 560.0, true, |ui| {
        closed = heading(ui, look, tr("Assistant settings"), "ai-settings");
        ui.label(
            RichText::new(tr("Provider"))
                .size(font_size::SMALL)
                .color(color(p.text_secondary)),
        );
        ui.horizontal_wrapped(|ui| {
            for provider in Provider::ALL {
                if ui
                    .selectable_label(state.provider == provider, provider.name())
                    .clicked()
                    && state.provider != provider
                {
                    switched = Some(provider);
                }
            }
        });
        ui.add_space(8.0);
        field(
            ui,
            look,
            tr("Model"),
            &mut state.model,
            state.provider.default_model(),
        );
        ui.add_space(6.0);
        field(
            ui,
            look,
            tr("Address (leave empty for the usual one)"),
            &mut state.base_url,
            state.provider.default_base(),
        );
        if state.provider.needs_key() {
            ui.add_space(8.0);
            ui.label(
                RichText::new(match state.has_key {
                    Some(true) => tr("An API key is saved."),
                    Some(false) => tr("No API key is saved yet."),
                    None => tr("Looking for a saved key…"),
                })
                .size(font_size::SMALL)
                .color(color(p.text_secondary)),
            );
            cr::field_frame(look)
                .inner_margin(egui::Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.key_input)
                            .password(true)
                            .frame(egui::Frame::NONE)
                            .hint_text(tr("Paste an API key"))
                            .align(Align2::LEFT_CENTER)
                            .desired_width(f32::INFINITY),
                    )
                });
            ui.horizontal_wrapped(|ui| {
                let ok = codigo_ai::secret::clean(&state.key_input).is_some();
                if crate::widgets::primary_button(ui, look, tr("Save key"), ok).clicked() {
                    save_key = true;
                }
                if crate::widgets::secondary_button(
                    ui,
                    look,
                    tr("Remove key"),
                    state.has_key == Some(true),
                )
                .clicked()
                {
                    remove_key = true;
                }
            });
            ui.label(
                RichText::new(tr(
                    "The key is kept in the system keyring and is sent only to the provider.",
                ))
                .size(font_size::SMALL)
                .color(color(p.text_tertiary)),
            );
        } else if state.provider == Provider::Ollama {
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr("Ollama runs on this computer: nothing leaves it."))
                    .size(font_size::SMALL)
                    .color(color(p.text_secondary)),
            );
        }
    });
    if let Some(provider) = switched {
        state.provider = provider;
        state.model.clear();
        state.base_url.clear();
        state.key_input.clear();
        state.has_key = None;
        ask_has_key(app, provider);
    }
    if save_key {
        if let Some(key) = codigo_ai::secret::clean(&state.key_input) {
            let provider = state.provider;
            spawn(app, move || {
                let result = codigo_ai::secret::store(provider, &key).map_err(|e| e.to_string());
                AiMsg::KeyStored(provider, key, result)
            });
        }
    }
    if remove_key {
        let provider = state.provider;
        spawn(app, move || {
            AiMsg::KeyRemoved(
                provider,
                codigo_ai::secret::delete(provider).map_err(|e| e.to_string()),
            )
        });
    }
    // Choices apply as they are made.
    let changed = app.settings.ai_provider != state.provider.id()
        || app.settings.ai_model != state.model.trim()
        || app.settings.ai_base_url != state.base_url.trim();
    if changed {
        app.settings.ai_provider = state.provider.id().to_owned();
        app.settings.ai_model = state.model.trim().to_owned();
        app.settings.ai_base_url = state.base_url.trim().to_owned();
        app.settings.sanitize();
        app.save_settings();
    }
    if closed || dismissed {
        return (Overlay::None, true);
    }
    (Overlay::AiSettings(state), false)
}

fn field(ui: &mut Ui, look: &Look, label: &str, value: &mut String, hint: &str) {
    let p = look.palette;
    ui.label(
        RichText::new(label)
            .size(font_size::SMALL)
            .color(color(p.text_secondary)),
    );
    cr::field_frame(look)
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(value)
                    .frame(egui::Frame::NONE)
                    .hint_text(hint)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(f32::INFINITY),
            )
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_provider_follows_the_setting() {
        assert_eq!(Provider::from_id("ollama"), Provider::Ollama);
        assert_eq!(Provider::from_id("nonsense"), Provider::Anthropic);
    }
}
