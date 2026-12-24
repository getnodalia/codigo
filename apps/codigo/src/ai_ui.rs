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
use std::sync::{mpsc, Arc};
use std::time::Duration;

use codigo_ai::agent::{Call, Entry};
use codigo_ai::context::{self, Active, Context};
use codigo_ai::edits::{self, Change, FileEdit, Locate};
use codigo_ai::normalize;
use codigo_ai::prompts::{self, Task};
use codigo_ai::run::{self, Approval, Event, Host, Job};
use codigo_ai::secret::Owner;
use codigo_ai::tools::{Done, Policy, Risk, Sandbox};
use codigo_ai::{Config, Message, Provider};
use codigo_engine::DocId;
use codigo_text::Edit;
use egui::{Align2, FontId, RichText, ScrollArea, Ui};
use nodalia_theme::creator::{self as cr, Look};
use nodalia_theme::font_size;
use nodalia_theme::for_egui::color;

use crate::app::{App, Msg};
use crate::desk::{self, Begin, Work};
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
    /// One step the agent took: a file read, a change, a command.
    Tool,
}

/// How a step of the agent stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ran {
    Running,
    Done(String),
    Failed(String),
}

/// A step the agent took, shown as one line in the conversation.
pub struct ToolRow {
    pub id: String,
    pub call: Call,
    pub state: Ran,
    /// An agent outside Código took it (`door.rs`), so the end of a run here does not end it.
    pub outside: bool,
}

/// A step that waits for the person's yes.
pub struct Pending {
    pub call: Call,
    pub risk: Risk,
    reply: mpsc::Sender<bool>,
}

impl Pending {
    pub fn new(call: Call, risk: Risk) -> (Pending, mpsc::Receiver<bool>) {
        let (reply, answer) = mpsc::channel();
        (Pending { call, risk, reply }, answer)
    }

    pub fn answer(self, yes: bool) {
        // Whoever asked may have given up.
        let _ = self.reply.send(yes);
    }
}

/// A step of the run that is being done in the editor, and who waits for it.
struct AtDesk {
    work: Box<Work>,
    reply: mpsc::Sender<Option<Done>>,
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
    /// Tells a turn apart when the list changes under an answer that is still on its way.
    pub uid: u64,
    pub edits: Vec<Proposal>,
    pub role: Who,
    /// What the panel shows.
    pub shown: String,
    /// What was sent (a task turn carries the code).
    pub sent: String,
    pub target: Option<Target>,
    pub tool: Option<ToolRow>,
}

#[derive(Default)]
pub struct AiPanel {
    pub turns: Vec<Turn>,
    /// What the agent has been told and has done, in the form the provider takes.
    pub transcript: Vec<Entry>,
    /// Stops the run in progress; a new one is made for each run.
    pub cancel: Arc<AtomicBool>,
    pub approval: Option<Pending>,
    at_desk: Vec<AtDesk>,
    pub input: String,
    pub with_selection: bool,
    pub busy: bool,
    /// The answer that is awaited; older answers are dropped.
    pub serial: u64,
    /// Keys that could not go to a keyring, kept for this session only.
    pub session_keys: HashMap<Provider, String>,
    pub focus: bool,
    pub scroll_down: bool,
    /// A commit message is being written.
    pub writing_commit: bool,
    /// The answer to this request replaces the code it was about as soon as it arrives (Edit
    /// with AI); the replacement is one undo step.
    pub auto_apply: Option<u64>,
    next_uid: u64,
}

impl AiPanel {
    fn fresh_uid(&mut self) -> u64 {
        self.next_uid += 1;
        self.next_uid
    }

    fn add_step(&mut self, call: Call, outside: bool) {
        let uid = self.fresh_uid();
        self.scroll_down = true;
        self.turns.push(Turn {
            uid,
            edits: Vec::new(),
            role: Who::Tool,
            shown: String::new(),
            sent: String::new(),
            target: None,
            tool: Some(ToolRow {
                id: call.id.clone(),
                call,
                state: Ran::Running,
                outside,
            }),
        });
    }

    fn end_step(&mut self, id: &str, outside: bool, state: Ran) {
        if let Some(row) = self
            .turns
            .iter_mut()
            .rev()
            .filter_map(|t| t.tool.as_mut())
            .find(|r| r.outside == outside && r.id == id)
        {
            row.state = state;
        }
    }
}

/// Show a step an agent outside Código takes.
pub fn step_began(ai: &mut AiPanel, call: &Call) {
    ai.add_step(call.clone(), true);
}

/// Show how a step of an agent outside Código ended.
pub fn step_ended(ai: &mut AiPanel, id: &str, done: &Done) {
    let state = if done.error {
        Ran::Failed(done.text.clone())
    } else {
        Ran::Done(done.text.clone())
    };
    ai.end_step(id, true, state);
}

pub enum AiMsg {
    /// A suggestion for the caret, or why there is none.
    Inline(crate::inline_ui::Done),
    NextEdit(crate::nextedit_ui::Done),
    /// The message written for the staged changes, or why not.
    CommitMessage(Result<String, String>),
    /// The changes to review, ready to go to the assistant.
    ReviewDiff(Result<(String, String), String>),
    Reply {
        serial: u64,
        target: Option<Target>,
        result: Result<String, String>,
    },
    /// Whose key is saved for the provider, if there is one.
    HasKey(Provider, Option<Owner>),
    /// A key was kept, or why not.
    KeyStored(Provider, String, Result<(), String>),
    KeyRemoved(Provider, Result<(), String>),
    /// Something the agent did or said.
    Agent {
        serial: u64,
        event: Event,
    },
    /// The agent waits for a yes to something.
    Ask {
        serial: u64,
        approval: Approval,
        reply: mpsc::Sender<bool>,
    },
    /// The agent wants something done in the editor. The answer is `None` when it is the
    /// project's files on disk that answer it.
    Editor {
        serial: u64,
        call: Call,
        sandbox: Sandbox,
        reply: mpsc::Sender<Option<Done>>,
    },
    /// The agent's run ended.
    AgentDone {
        serial: u64,
        entries: Vec<Entry>,
        result: Result<(), String>,
    },
    /// A file the assistant proposed was written, or why not.
    Created {
        uid: u64,
        index: usize,
        path: PathBuf,
        result: Result<(), String>,
    },
}

pub(crate) fn config(app: &App) -> Config {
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

pub(crate) fn policy(app: &App) -> Policy {
    Policy::from_id(&app.settings.ai_policy)
}

/// Run a short request off the UI thread with the provider chosen for suggestions: the model for
/// suggestions as you type when one is set, the key from this session, `cache` or the keyring.
/// `work` gets the provider's settings and key; `done` turns what it returns, and the key that had
/// to be read from the keyring (to remember in `cache`), into the message for the UI.
pub fn spawn_short<T: Send + 'static>(
    app: &App,
    name: &str,
    cache: &std::collections::HashMap<Provider, String>,
    work: impl FnOnce(&Config, Option<&str>) -> Result<T, String> + Send + 'static,
    done: impl FnOnce(Option<(Provider, String)>, Result<T, String>) -> AiMsg + Send + 'static,
) {
    let mut cfg = config(app);
    if !app.settings.ai_inline_model.trim().is_empty() {
        cfg.model = app.settings.ai_inline_model.trim().to_owned();
    }
    let known = app
        .ai
        .session_keys
        .get(&cfg.provider)
        .or_else(|| cache.get(&cfg.provider))
        .cloned();
    let tx = app.sender();
    let repaint = app.egui_ctx().clone();
    let _ = std::thread::Builder::new()
        .name(name.to_owned())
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
                work(&cfg, key.as_deref())
            };
            let _ = tx.send(Msg::Ai(done(fetched, result)));
            repaint.request_repaint();
        });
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
    app.assistant_open = true;
    app.session_dirty = true;
    app.ai.focus = true;
}

/// The key for the provider: the one kept for this session, else the keyring's. Call it on a
/// worker thread.
fn key_for(cfg: &Config, session: Option<String>) -> Option<String> {
    if cfg.provider.needs_key() {
        session.or_else(|| codigo_ai::secret::load(cfg.provider))
    } else {
        None
    }
}

// --- Edit with AI -----------------------------------------------------------------------------

/// The box that asks what to change in the selection.
pub struct EditSetup {
    instruction: String,
    focus: bool,
    target: Target,
    code: String,
    language: &'static str,
}

/// Ask what to change in the selection, or in the line the caret is on.
pub fn open_edit(app: &mut App) {
    let Some(tab) = app.tabs.get(app.active) else {
        app.toast(tr("Open a file first."));
        return;
    };
    let b = tab.doc.buffer();
    let sel = b.primary();
    let range = if sel.start() == sel.end() {
        let line = b.line_of(sel.head);
        b.line_start(line)..b.line_end(line)
    } else {
        sel.start()..sel.end()
    };
    if range.len() > 40_000 {
        app.toast(tr("Select less code to edit at once."));
        return;
    }
    let code = b.slice(range.clone());
    let file = tab
        .doc
        .file_name()
        .unwrap_or_else(|| tr("Untitled").to_owned());
    app.overlay = Overlay::AiEdit(EditSetup {
        instruction: String::new(),
        focus: true,
        target: Target {
            doc: tab.doc.id(),
            range,
            revision: b.revision(),
            file,
        },
        code,
        language: tab.doc.language().id,
    });
}

pub fn edit_overlay(
    ctx: &egui::Context,
    app: &mut App,
    look: &Look,
    mut setup: EditSetup,
) -> Shown {
    let p = look.palette;
    let mut closed = false;
    let mut go = false;
    let lines = setup.code.lines().count().max(1);
    let dismissed = modal(ctx, look, "ai-edit", 560.0, true, |ui| {
        closed = heading(ui, look, tr("Edit with AI"), "ai-edit");
        let response = cr::field_frame(look)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut setup.instruction)
                        .frame(egui::Frame::NONE)
                        .hint_text(tr("Describe the change…"))
                        .align(Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY)
                        .font(egui::FontId::proportional(font_size::LARGE)),
                )
            })
            .inner;
        if setup.focus {
            response.request_focus();
            setup.focus = false;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(trf(
                "Changes {} line(s) of {}. Undo brings the old code back.",
                &[&lines.to_string(), &setup.target.file],
            ))
            .size(font_size::SMALL)
            .color(color(p.text_tertiary)),
        );
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            go = true;
        }
    });
    if closed || dismissed {
        return (Overlay::None, true);
    }
    let text = setup.instruction.trim().to_owned();
    if go && !text.is_empty() {
        if app.ai.busy {
            app.toast(tr("The assistant is still answering."));
            return (Overlay::AiEdit(setup), false);
        }
        let sent = format!(
            "{text}\n\nFile: {}\n\n{}\n\nReply with only the complete replacement for this code, \
in one fenced code block and nothing else.",
            setup.target.file,
            prompts::fenced(setup.language, &setup.code)
        );
        let gathered = gather(app, "");
        send_chat(app, text, sent, Some(setup.target), gathered);
        app.ai.auto_apply = Some(app.ai.serial);
        app.focus_editor = true;
        return (Overlay::None, true);
    }
    (Overlay::AiEdit(setup), false)
}

/// Write the commit message for what is staged, taking the text already in the box as a draft.
pub fn commit_message(app: &mut App) {
    let Some(root) = app.vcs.root.clone() else {
        app.toast(tr("This folder is not a git repository."));
        return;
    };
    if app.ai.writing_commit {
        return;
    }
    app.ai.writing_commit = true;
    app.save_all();
    let cfg = config(app);
    let draft = app.vcs.message.clone();
    let session = app.ai.session_keys.get(&cfg.provider).cloned();
    spawn(app, move || {
        let result = (|| {
            let repo = codigo_git::Repo::discover(&root)
                .ok_or_else(|| tr("This folder is not a git repository.").to_owned())?;
            let diff = repo.changes_diff(true).map_err(|e| e.to_string())?;
            if diff.trim().is_empty() {
                return Err(tr("Stage the changes to commit first.").to_owned());
            }
            let recent: Vec<String> = repo
                .log(12)
                .map(|log| log.into_iter().map(|c| c.subject).collect())
                .unwrap_or_default();
            let key = key_for(&cfg, session);
            if cfg.provider.needs_key() && key.is_none() {
                return Err(tr("Add your API key in the assistant settings first.").to_owned());
            }
            codigo_ai::changes::commit_message(&cfg, key.as_deref(), &diff, &recent, &draft)
                .map_err(|e| e.to_string())
        })();
        AiMsg::CommitMessage(result)
    });
}

/// Ask the assistant to review the staged changes, or all of them when nothing is staged.
pub fn review_changes(app: &mut App) {
    let Some(root) = app.vcs.root.clone() else {
        app.toast(tr("This folder is not a git repository."));
        return;
    };
    let staged = app
        .vcs
        .status
        .as_ref()
        .is_some_and(|s| s.staged().next().is_some());
    app.save_all();
    spawn(app, move || {
        let result = (|| {
            let repo = codigo_git::Repo::discover(&root)
                .ok_or_else(|| tr("This folder is not a git repository.").to_owned())?;
            let diff = repo.changes_diff(staged).map_err(|e| e.to_string())?;
            if diff.trim().is_empty() {
                return Err(tr("There are no changes to review.").to_owned());
            }
            let (shown, what) = if staged {
                (tr("Review the staged changes"), "the staged changes")
            } else {
                (tr("Review my changes"), "the changes in the working tree")
            };
            Ok((
                shown.to_owned(),
                codigo_ai::changes::review_prompt(what, &diff),
            ))
        })();
        AiMsg::ReviewDiff(result)
    });
}

/// Ask the assistant about what the console printed: the selected lines of the active console,
/// else the end of its output. With `latest_failure`, a task that failed wins over the active
/// console, so the command finds the error wherever it is.
pub fn fix_output(app: &mut App, latest_failure: bool) {
    let Some(out) = crate::terminal_ui::output_for_ai(app, latest_failure) else {
        app.toast(tr("There is no output to ask about."));
        return;
    };
    let shown = match out.exit {
        Some(code) if code != 0 => trf("Fix the error in {}", &[&out.title]),
        _ => trf("Explain the output of {}", &[&out.title]),
    };
    let sent = codigo_ai::output::prompt(&out.title, out.exit, &out.text, out.selected);
    show(app);
    let gathered = gather(app, "");
    send(app, shown, sent, None, gathered);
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
    /// The project folder and the question, when it asked to look through the project (`@codebase`):
    /// searched off the UI thread.
    search: Option<(PathBuf, String)>,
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
            found: Vec::new(),
        },
        from_disk,
        search: root
            .filter(|_| codigo_ai::retrieve::asked(typed))
            .map(|r| (r, typed.to_owned())),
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
        + " "
        + tr("Write @codebase to search the whole project.")
}

/// The first instruction and what the assistant is told about the project.
fn system_text(base: &str, gathered: Option<Gathered>) -> String {
    let Some(mut g) = gathered else {
        return base.to_owned();
    };
    for (rel, abs) in g.from_disk {
        if let Ok(text) = std::fs::read_to_string(&abs) {
            g.context.attached.push((rel, text));
        }
    }
    if let Some((root, question)) = &g.search {
        g.context.found = codigo_ai::retrieve::search(root, &g.context.files, question);
    }
    let ctx = g.context.render();
    if ctx.is_empty() {
        base.to_owned()
    } else {
        format!("{base}\n\n{ctx}")
    }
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
    let root = app.project.as_ref().map(|p| p.root.clone());
    match root {
        Some(root) if app.settings.ai_agent => send_agent(app, root, shown, sent, gathered),
        _ => send_chat(app, shown, sent, target, gathered),
    }
}

/// Work on the request as an agent: it looks, changes files and runs commands by itself, and
/// every step shows in the conversation as it happens.
fn send_agent(
    app: &mut App,
    root: PathBuf,
    shown: String,
    sent: String,
    gathered: Option<Gathered>,
) {
    let cfg = config(app);
    let uid = app.ai.fresh_uid();
    app.ai.turns.push(Turn {
        uid,
        edits: Vec::new(),
        role: Who::User,
        shown,
        sent: sent.clone(),
        target: None,
        tool: None,
    });
    app.ai.busy = true;
    app.ai.serial += 1;
    app.ai.scroll_down = true;
    app.ai.cancel = Arc::new(AtomicBool::new(false));
    let serial = app.ai.serial;
    let cancel = app.ai.cancel.clone();
    let policy = policy(app);
    let mut entries = app.ai.transcript.clone();
    entries.push(Entry::User(sent));
    run::fit(&mut entries, MAX_TRANSCRIPT);
    let session_key = app.ai.session_keys.get(&cfg.provider).cloned();
    let tx = app.sender();
    let ctx = app.egui_ctx().clone();
    let _ = std::thread::Builder::new()
        .name("codigo-agent".into())
        .spawn(move || {
            let key = if cfg.provider.needs_key() {
                session_key.or_else(|| codigo_ai::secret::load(cfg.provider))
            } else {
                None
            };
            let result = match Sandbox::new(&root) {
                _ if cfg.provider.needs_key() && key.is_none() => {
                    Err(tr("Add your API key in the assistant settings first.").to_owned())
                }
                None => Err(tr("The project folder cannot be read.").to_owned()),
                Some(sandbox) => {
                    let system = system_text(prompts::AGENT_SYSTEM, gathered);
                    let mut host = UiHost {
                        tx: tx.clone(),
                        ctx: ctx.clone(),
                        serial,
                        cancel: cancel.clone(),
                        sandbox: sandbox.clone(),
                    };
                    let job = Job {
                        config: &cfg,
                        key: key.as_deref(),
                        system: &system,
                        sandbox: &sandbox,
                        policy,
                        cancel: &cancel,
                    };
                    run::run(&job, &mut entries, &mut host).map_err(|e| e.to_string())
                }
            };
            let _ = tx.send(Msg::Ai(AiMsg::AgentDone {
                serial,
                entries,
                result,
            }));
            ctx.request_repaint();
        });
}

/// What the whole conversation may weigh when it goes to the provider.
const MAX_TRANSCRIPT: usize = 300_000;

/// The window's side of an agent run: it shows what happens and carries the person's answers.
struct UiHost {
    tx: std::sync::mpsc::Sender<Msg>,
    ctx: egui::Context,
    serial: u64,
    cancel: Arc<AtomicBool>,
    sandbox: Sandbox,
}

impl UiHost {
    /// The window's answer, or `None` when the run is stopped or the window is gone.
    fn wait<T>(&self, answer: &mpsc::Receiver<T>) -> Option<T> {
        self.ctx.request_repaint();
        loop {
            match answer.recv_timeout(Duration::from_millis(200)) {
                Ok(it) => return Some(it),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Host for UiHost {
    fn event(&mut self, event: Event) {
        let _ = self.tx.send(Msg::Ai(AiMsg::Agent {
            serial: self.serial,
            event,
        }));
        self.ctx.request_repaint();
    }

    fn approve(&mut self, approval: &Approval) -> bool {
        let (reply, answer) = mpsc::channel();
        let sent = self.tx.send(Msg::Ai(AiMsg::Ask {
            serial: self.serial,
            approval: approval.clone(),
            reply,
        }));
        sent.is_ok() && self.wait(&answer).unwrap_or(false)
    }

    fn editor(&mut self, call: &Call) -> Option<Done> {
        let (reply, answer) = mpsc::channel();
        let sent = self.tx.send(Msg::Ai(AiMsg::Editor {
            serial: self.serial,
            call: call.clone(),
            sandbox: self.sandbox.clone(),
            reply,
        }));
        let answer = sent.ok().and_then(|()| self.wait(&answer));
        answer.unwrap_or_else(|| Some(Done::err("stopped")))
    }
}

/// Go on with what the agent has under way in the editor. Called once a frame.
pub fn poll(app: &mut App) {
    if app.ai.at_desk.is_empty() {
        return;
    }
    let stopped = app.ai.cancel.load(Ordering::Relaxed);
    for mut step in std::mem::take(&mut app.ai.at_desk) {
        if stopped {
            desk::abandon(app, &step.work);
        } else if let Some(done) = desk::step(app, &mut step.work) {
            let _ = step.reply.send(Some(done));
        } else {
            app.ai.at_desk.push(step);
        }
    }
    app.egui_ctx().request_repaint_after(desk::LOOK_AGAIN);
}

fn send_chat(
    app: &mut App,
    shown: String,
    sent: String,
    target: Option<Target>,
    gathered: Option<Gathered>,
) {
    let cfg = config(app);
    let uid = app.ai.fresh_uid();
    app.ai.turns.push(Turn {
        uid,
        edits: Vec::new(),
        role: Who::User,
        shown,
        sent,
        target: target.clone(),
        tool: None,
    });
    app.ai.busy = true;
    app.ai.serial += 1;
    app.ai.scroll_down = true;
    let serial = app.ai.serial;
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
    spawn(app, move || {
        let key = if cfg.provider.needs_key() {
            session_key.or_else(|| codigo_ai::secret::load(cfg.provider))
        } else {
            None
        };
        let system = system_text(prompts::SYSTEM, gathered);
        let result = if cfg.provider.needs_key() && key.is_none() {
            Err(tr("Add your API key in the assistant settings first.").to_owned())
        } else {
            codigo_ai::complete(&cfg, key.as_deref(), &system, &messages).map_err(|e| e.to_string())
        };
        AiMsg::Reply {
            serial,
            target,
            result,
        }
    });
}

pub fn on_msg(app: &mut App, msg: AiMsg) {
    match msg {
        AiMsg::Inline(done) => crate::inline_ui::on_done(app, done),
        AiMsg::NextEdit(done) => crate::nextedit_ui::on_done(app, done),
        AiMsg::CommitMessage(result) => {
            app.ai.writing_commit = false;
            match result {
                Ok(text) => app.vcs.message = text,
                Err(e) => app.toast(e),
            }
        }
        AiMsg::ReviewDiff(result) => match result {
            Ok((shown, sent)) => {
                show(app);
                let gathered = gather(app, "");
                send(app, shown, sent, None, gathered);
            }
            Err(e) => app.toast(e),
        },
        AiMsg::Reply {
            serial,
            target,
            result,
        } => {
            if serial != app.ai.serial {
                return;
            }
            app.ai.busy = false;
            app.ai.scroll_down = true;
            let (text, role) = match result {
                Ok(t) => (t, Who::Assistant),
                Err(e) => (e, Who::Problem),
            };
            let proposals = if role == Who::Assistant {
                edits::parse(&text)
                    .into_iter()
                    .map(|edit| Proposal {
                        edit,
                        stand: Stand::Pending,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let shown = if proposals.is_empty() {
                normalize::markdown(&text)
            } else {
                normalize::markdown(&edits::strip(&text))
            };
            let uid = app.ai.fresh_uid();
            let direct = app.ai.auto_apply.take() == Some(serial)
                && role == Who::Assistant
                && target.is_some();
            app.ai.turns.push(Turn {
                uid,
                edits: proposals,
                role,
                shown,
                sent: text,
                target,
                tool: None,
            });
            if direct {
                let turn = app.ai.turns.len() - 1;
                if app
                    .ai
                    .turns
                    .get(turn)
                    .is_some_and(|t| prompts::first_code_block(&t.sent).is_some())
                {
                    apply(app, turn);
                } else {
                    app.toast(tr("The answer had no code to put in."));
                    show(app);
                }
            }
        }
        AiMsg::Agent { serial, event } => {
            if serial != app.ai.serial {
                return;
            }
            app.ai.scroll_down = true;
            match event {
                Event::Say(text) => {
                    let uid = app.ai.fresh_uid();
                    app.ai.turns.push(Turn {
                        uid,
                        edits: Vec::new(),
                        role: Who::Assistant,
                        shown: normalize::markdown(&text),
                        sent: text,
                        target: None,
                        tool: None,
                    });
                }
                Event::Start(call) => app.ai.add_step(call, false),
                Event::Done { id, error, text } => {
                    let state = if error {
                        Ran::Failed(text)
                    } else {
                        Ran::Done(text)
                    };
                    app.ai.end_step(&id, false, state);
                }
                Event::Changed(path) => app.file_written_by_assistant(&path),
            }
        }
        AiMsg::Ask {
            serial,
            approval,
            reply,
        } => {
            if serial != app.ai.serial {
                let _ = reply.send(false);
                return;
            }
            app.ai.scroll_down = true;
            app.ai.approval = Some(Pending {
                call: approval.call,
                risk: approval.risk,
                reply,
            });
        }
        AiMsg::Editor {
            serial,
            call,
            sandbox,
            reply,
        } => {
            if serial != app.ai.serial || app.ai.cancel.load(Ordering::Relaxed) {
                return;
            }
            match desk::begin(app, &sandbox, &call) {
                Begin::Done(done) => {
                    let _ = reply.send(Some(done));
                }
                Begin::Files => {
                    let _ = reply.send(None);
                }
                Begin::Wait(work) => app.ai.at_desk.push(AtDesk { work, reply }),
            }
        }
        AiMsg::AgentDone {
            serial,
            mut entries,
            result,
        } => {
            if serial != app.ai.serial {
                return;
            }
            app.ai.busy = false;
            app.ai.approval = None;
            app.ai.scroll_down = true;
            // A request that never got an answer is not kept, so asking again starts clean.
            if matches!(entries.last(), Some(Entry::User(_))) {
                entries.pop();
            }
            app.ai.transcript = entries;
            // Tools that were still running when it ended did not finish.
            for row in app.ai.turns.iter_mut().filter_map(|t| t.tool.as_mut()) {
                if row.state == Ran::Running && !row.outside {
                    row.state = Ran::Failed(String::new());
                }
            }
            if let Err(e) = result {
                let uid = app.ai.fresh_uid();
                let stopped = app.ai.cancel.load(Ordering::Relaxed);
                app.ai.turns.push(Turn {
                    uid,
                    edits: Vec::new(),
                    role: Who::Problem,
                    shown: if stopped {
                        tr("Stopped.").to_owned()
                    } else {
                        e.clone()
                    },
                    sent: e,
                    target: None,
                    tool: None,
                });
            }
            app.project_changed_by_assistant();
        }
        AiMsg::HasKey(provider, has) => {
            if let Overlay::AiSettings(s) = &mut app.overlay {
                if s.provider == provider {
                    s.key = Some(has);
                }
            }
        }
        AiMsg::KeyStored(provider, key, result) => {
            if let Overlay::AiSettings(s) = &mut app.overlay {
                s.key_input.clear();
                s.key = Some(Some(Owner::Codigo));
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
                s.key = None;
            }
            // Without it, the key of another Nodalia app may be the one in use.
            ask_has_key(app, provider);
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
            ScrollArea::vertical()
                .id_salt(("ai-diff", &proposal.edit.path, removed.len(), added.len()))
                .max_height(CARD_LINES as f32 * 15.0)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    for (mark, lines, ink) in [
                        ("−", &removed, p.status_danger_fg),
                        ("+", &added, p.status_success_fg),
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

/// Stop the run in progress, and the step it is waiting on.
fn stop_run(app: &mut App) {
    app.ai.cancel.store(true, Ordering::Relaxed);
    if let Some(pending) = app.ai.approval.take() {
        pending.answer(false);
    }
    crate::door::stop(app);
}

/// The words for a step: what it does, and to what.
fn tool_label(call: &Call) -> String {
    let what = codigo_ai::tools::summary(call);
    match call.name.as_str() {
        "list_files" if what.is_empty() => tr("Listing the project").to_owned(),
        "list_files" => trf("Listing {}", &[&what]),
        "read_file" => trf("Reading {}", &[&what]),
        "search" => trf("Searching for {}", &[&what]),
        "edit_file" => trf("Editing {}", &[&what]),
        "write_file" => trf("Writing {}", &[&what]),
        "run_command" => trf("Running {}", &[&what]),
        "editor_state" => tr("Looking at the editor").to_owned(),
        "open_file" => trf("Opening {}", &[&what]),
        "save_file" => trf("Saving {}", &[&what]),
        "problems" => tr("Looking for problems").to_owned(),
        "look_up" => trf("Looking up {}", &[&what]),
        "rename_symbol" => trf("Renaming {}", &[&what]),
        "format_file" => trf("Formatting {}", &[&what]),
        "quality" => tr("Checking the code's quality").to_owned(),
        _ => what,
    }
}

/// What a provider is called, in the person's language.
pub(crate) fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Ollama => tr("Ollama (this computer)"),
        Provider::Custom => tr("OpenAI-compatible"),
        named => named.name(),
    }
}

pub(crate) fn tool_icon(call: &Call) -> &'static str {
    match call.name.as_str() {
        "list_files" => "folder",
        "read_file" => "file-text",
        "search" => "search",
        "edit_file" => "pencil",
        "write_file" => "plus",
        "open_file" => "file-text",
        "save_file" => "save",
        "problems" => "warning",
        "look_up" => "search",
        "rename_symbol" | "format_file" => "pencil",
        "quality" => "check",
        "run_command" => "terminal",
        _ => "code",
    }
}

/// One step of the agent as a quiet line: an icon, what it does and how it ended. A command's
/// output, and the reason a step failed, open under it.
fn tool_row(ui: &mut Ui, look: &Look, row: &ToolRow) {
    let p = look.palette;
    let label = tool_label(&row.call);
    let detail = match &row.state {
        Ran::Failed(text) | Ran::Done(text)
            if row.call.name == "run_command" || matches!(row.state, Ran::Failed(_)) =>
        {
            Some(text.trim())
        }
        _ => None,
    }
    .filter(|t| !t.is_empty());
    let header = |ui: &mut Ui| {
        crate::widgets::icon(ui, tool_icon(&row.call), 13.0, color(p.text_tertiary));
        ui.add(
            egui::Label::new(
                RichText::new(label.clone())
                    .font(if row.call.name == "run_command" {
                        FontId::monospace(font_size::SMALL)
                    } else {
                        FontId::proportional(font_size::SMALL)
                    })
                    .color(color(p.text_secondary)),
            )
            .truncate(),
        );
        match &row.state {
            Ran::Running => {
                ui.add(egui::Spinner::new().size(11.0));
            }
            Ran::Done(_) => {
                crate::widgets::icon(ui, "check", 12.0, color(p.status_success_fg));
            }
            Ran::Failed(_) => {
                crate::widgets::icon(ui, "close", 12.0, color(p.status_danger_fg));
            }
        }
    };
    ui.add_space(2.0);
    match detail {
        Some(text) => {
            let id = ui.make_persistent_id(("ai-tool", &row.id));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, header)
                .body(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(clip_lines(text, 40))
                                .font(FontId::monospace(font_size::SMALL))
                                .color(color(p.text_secondary)),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
        }
        None => {
            ui.horizontal(header);
        }
    }
}

/// The first `max` lines of `text`.
fn clip_lines(text: &str, max: usize) -> String {
    let mut lines: Vec<&str> = text.lines().take(max + 1).collect();
    let more = lines.len() > max;
    lines.truncate(max);
    let mut out = lines.join("\n");
    if more {
        out.push_str("\n…");
    }
    out
}

/// The question the agent asks before something it was told to ask about: what it wants to do,
/// and Allow or Don't allow.
fn approval_card(ui: &mut Ui, look: &Look, pending: &Pending, policy: Policy) -> Option<bool> {
    let p = look.palette;
    let mut answer = None;
    ui.add_space(6.0);
    egui::Frame::NONE
        .fill(color(p.surface_raised))
        .stroke(egui::Stroke::new(
            1.0,
            color(if pending.risk == Risk::Dangerous {
                p.status_danger_fg
            } else {
                p.border_strong
            }),
        ))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let why = if pending.risk == Risk::Dangerous {
                tr("This could lose work or reach outside the project. Allow it?")
            } else if policy == Policy::Careful {
                tr("Allow this step?")
            } else {
                tr("The assistant is asking before it goes on.")
            };
            ui.add(
                egui::Label::new(
                    RichText::new(why)
                        .strong()
                        .size(font_size::SMALL)
                        .color(color(p.text_primary)),
                )
                .wrap(),
            );
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(tool_label(&pending.call))
                        .font(FontId::monospace(font_size::SMALL))
                        .color(color(p.text_secondary)),
                )
                .wrap(),
            );
            if pending.call.name == "edit_file" {
                if let (Some(old), Some(new)) =
                    (pending.call.str("old_text"), pending.call.str("new_text"))
                {
                    let (removed, added) = edits::diff_lines(old, new);
                    for (mark, lines, ink) in [
                        ("−", &removed, p.status_danger_fg),
                        ("+", &added, p.status_success_fg),
                    ] {
                        for line in lines.iter().take(12) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{mark} {line}"))
                                        .font(FontId::monospace(font_size::SMALL))
                                        .color(color(ink)),
                                )
                                .wrap_mode(egui::TextWrapMode::Truncate),
                            );
                        }
                    }
                }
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
                app.ai.transcript.clear();
                app.ai.busy = false;
                app.ai.serial += 1;
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let model = cfg.model.trim();
                let model = if model.is_empty() { "—" } else { model };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{} · {}", provider_name(cfg.provider), model))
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
    let mut answer: Option<bool> = None;
    ScrollArea::vertical()
        .id_salt("ai-turns")
        .max_height(height)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if app.ai.turns.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(if app.settings.ai_agent && app.project.is_some() {
                            tr("Tell the assistant what to do and it gets on with it: it reads your project, edits files and runs commands, and you see every step. Stop it at any time. Mention a file with @name. Nothing is sent until you ask.")
                        } else {
                            tr("Ask about your code, or use the Assistant menu on a selection. It can see the open file and propose changes you accept or reject. Mention a file with @name. Nothing is sent until you ask.")
                        })
                        .size(font_size::SMALL)
                        .color(color(p.text_secondary)),
                    )
                    .wrap(),
                );
            }
            for (i, turn) in app.ai.turns.iter().enumerate() {
                if let Some(row) = &turn.tool {
                    tool_row(ui, look, row);
                    continue;
                }
                ui.add_space(6.0);
                let (who, tint) = match turn.role {
                    Who::User => (tr("You"), color(p.text_secondary)),
                    Who::Assistant => (tr("Assistant"), color(p.accent_text)),
                    Who::Problem => (tr("Problem"), color(p.status_danger_fg)),
                    Who::Tool => continue,
                };
                ui.label(RichText::new(who).strong().size(font_size::SMALL).color(tint));
                if turn.role == Who::Assistant {
                    crate::markdown::show(ui, look, &turn.shown);
                } else {
                    ui.add(
                        egui::Label::new(RichText::new(&turn.shown).color(color(p.text_primary)))
                            .wrap(),
                    );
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
            let busy = app.ai.busy || app.door.working();
            if let Some(pending) = app.ai.approval.as_ref().or(app.door.asking.as_ref()) {
                if let Some(yes) = approval_card(ui, look, pending, policy(app)) {
                    answer = Some(yes);
                }
            } else if busy {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0));
                    ui.label(RichText::new(tr("Working…")).color(color(p.text_secondary)));
                });
            }
        });
    if let Some(yes) = answer {
        if let Some(pending) = app.ai.approval.take().or_else(|| app.door.asking.take()) {
            pending.answer(yes);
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
        let ready = !app.ai.input.trim().is_empty() && !app.ai.busy;
        if app.ai.busy || app.door.working() {
            if crate::widgets::secondary_button(ui, look, tr("Stop"), true).clicked() {
                stop_run(app);
            }
        } else if crate::widgets::primary_button(ui, look, tr("Send"), ready).clicked() {
            send_now = true;
        }
    });
    if cfg.provider != Provider::Ollama {
        ui.label(
            RichText::new(if app.settings.ai_context {
                trf(
                    "What is listed above goes to {} with your question.",
                    &[provider_name(cfg.provider)],
                )
            } else {
                trf("Your question goes to {}.", &[provider_name(cfg.provider)])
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
    /// The model for suggestions as you type; empty for the same one.
    pub inline_model: String,
    pub base_url: String,
    pub key_input: String,
    /// Whose key the keyring holds for the provider; `None` while it is being asked.
    pub key: Option<Option<Owner>>,
}

pub fn open_settings(app: &mut App) {
    let cfg = config(app);
    app.overlay = Overlay::AiSettings(AiSettings {
        provider: cfg.provider,
        model: app.settings.ai_model.clone(),
        inline_model: app.settings.ai_inline_model.clone(),
        base_url: app.settings.ai_base_url.clone(),
        key_input: String::new(),
        key: None,
    });
    ask_has_key(app, cfg.provider);
}

fn ask_has_key(app: &App, provider: Provider) {
    spawn(app, move || {
        AiMsg::HasKey(
            provider,
            codigo_ai::secret::find(provider).map(|(_, owner)| owner),
        )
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
                    .selectable_label(state.provider == provider, provider_name(provider))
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
            tr("Model for suggestions as you type (optional)"),
            &mut state.inline_model,
            tr("Same as above"),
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
                RichText::new(match state.key {
                    Some(Some(Owner::Codigo)) => tr("An API key is saved."),
                    Some(Some(Owner::Suite)) => {
                        tr("The API key saved in another Nodalia app is used.")
                    }
                    Some(None) => tr("No API key is saved yet."),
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
                    state.key == Some(Some(Owner::Codigo)),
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
        state.key = None;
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
        || app.settings.ai_inline_model != state.inline_model.trim()
        || app.settings.ai_base_url != state.base_url.trim();
    if changed {
        app.settings.ai_provider = state.provider.id().to_owned();
        app.settings.ai_model = state.model.trim().to_owned();
        app.settings.ai_inline_model = state.inline_model.trim().to_owned();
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
