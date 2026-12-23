// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the assistant does in the editor itself: see what is open, show a place, ask the language
//! servers, rename and format through them, and run the quality analysis. The agent in the chat
//! and the agents outside Código (`door.rs`) both come through here.
//!
//! A file that is open belongs to the editor, not to the disk: the agent reads the text the person
//! sees, and its edits go into the same undo history. A file without unsaved changes is saved
//! after the edit, so builds see it; one the person was in the middle of is left unsaved.
//!
//! [`begin`] answers at once or returns [`Work`] to be looked at each frame with [`step`]: a
//! language server can take a while, and the window never waits for it.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use codigo_ai::agent::Call;
use codigo_ai::tools::{edited, numbered, replacement, Done, Sandbox};
use codigo_engine::{Answer, FileChange, Place, Query, QueryError, QueryKind, ServerState};
use codigo_engine::{Severity, Symbol};
use codigo_text::{Edit, Indent, Selection, Selections};
use serde_json::{json, Value};

use crate::app::App;
use crate::lsp_ui::{make_changes, tab_for};

/// How often waiting work is looked at when nothing else wakes the window.
pub const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// How long a language server has to start and answer.
const SERVER_PATIENCE: Duration = Duration::from_secs(60);
/// The servers have settled when they reported nothing new for this long.
const QUIET: Duration = Duration::from_millis(1200);
/// The most problems, places or parts of a file one answer lists.
const LISTED: usize = 100;
/// The most of the selection the state carries.
const SELECTION: usize = 8_000;
/// Files larger than this are not opened to show one line of them.
const PEEK: u64 = 1024 * 1024;

/// How a call starts.
pub enum Begin {
    Done(Done),
    Wait(Box<Work>),
    /// Nothing to do with the editor: the project's files on disk answer it.
    Files,
}

enum What {
    Problems {
        path: Option<PathBuf>,
        /// The last change the servers reported, and when.
        seen: (u64, Instant),
        /// The server was told the file is saved, which is what makes some of them check it.
        nudged: bool,
    },
    Ask {
        path: PathBuf,
        kind: QueryKind,
        /// Char offset in the file.
        at: usize,
        new_name: String,
        query: Option<Query>,
        /// The text the question is about.
        revision: u64,
    },
    /// Edits a server answered, waiting for their files to be open.
    Change(Vec<FileChange>),
    Quality {
        scope: PathBuf,
        reply: mpsc::Receiver<codigo_quality::Report>,
    },
}

/// A call that is still being answered.
pub struct Work {
    what: What,
    sandbox: Sandbox,
    since: Instant,
    /// Files opened only for this; they are closed again.
    opened: Vec<PathBuf>,
}

fn text<'a>(call: &'a Call, name: &str) -> &'a str {
    call.str(name).unwrap_or_default().trim()
}

fn number(call: &Call, name: &str) -> Option<usize> {
    call.args
        .get(name)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

/// Start answering `call`.
pub fn begin(app: &mut App, sandbox: &Sandbox, call: &Call) -> Begin {
    match start(app, sandbox, call) {
        Ok(b) => b,
        Err(e) => Begin::Done(Done::err(e)),
    }
}

fn start(app: &mut App, sandbox: &Sandbox, call: &Call) -> Result<Begin, String> {
    let wait = |what: What, opened: Vec<PathBuf>| {
        Begin::Wait(Box::new(Work {
            what,
            sandbox: sandbox.clone(),
            since: Instant::now(),
            opened,
        }))
    };
    Ok(match call.name.as_str() {
        "read_file" | "edit_file" | "write_file" => return open_file_call(app, sandbox, call),
        "editor_state" => Begin::Done(Done::ok(pretty(&state(app)))),
        "open_file" => Begin::Done(show(app, sandbox, call)?),
        "save_file" => {
            let path = file(sandbox, call)?;
            let i =
                tab_for(app, &path).ok_or("that file is not open, so it has nothing unsaved")?;
            if app.tabs.get(i).is_some_and(|t| t.doc.is_dirty()) {
                save(app, i)?;
                Begin::Done(Done::ok(format!("Saved {}", text(call, "path"))))
            } else {
                Begin::Done(Done::ok("It had no unsaved changes"))
            }
        }
        "problems" => {
            if !app.lsp.enabled() {
                return Err("language servers are turned off in Preferences; build or lint with run_command instead".into());
            }
            let (path, opened) = if text(call, "path").is_empty() {
                (None, Vec::new())
            } else {
                let path = file(sandbox, call)?;
                let opened = borrow(app, &path)?;
                (Some(path), opened)
            };
            let seen = (app.lsp.generation(), Instant::now());
            let what = What::Problems {
                path,
                seen,
                nudged: false,
            };
            wait(what, opened)
        }
        "look_up" | "rename_symbol" | "format_file" => {
            let kind = match (call.name.as_str(), text(call, "what")) {
                ("rename_symbol", _) => QueryKind::Rename,
                ("format_file", _) => QueryKind::Format,
                (_, "definition") => QueryKind::Definition,
                (_, "type_definition") => QueryKind::TypeDefinition,
                (_, "implementation") => QueryKind::Implementation,
                (_, "references") => QueryKind::References,
                (_, "documentation") => QueryKind::Hover,
                (_, "outline") => QueryKind::Symbols,
                (_, other) => {
                    return Err(format!(
                        "what cannot be '{other}': use definition, type_definition, implementation, references, documentation or outline"
                    ))
                }
            };
            let path = file(sandbox, call)?;
            let new_name = text(call, "new_name").to_owned();
            if kind == QueryKind::Rename && new_name.is_empty() {
                return Err("rename_symbol needs new_name".into());
            }
            let opened = borrow(app, &path)?;
            let at = if matches!(kind, QueryKind::Symbols | QueryKind::Format) {
                Ok(0)
            } else {
                find_name(app, &path, call)
            };
            let at = match at {
                Ok(at) => at,
                Err(e) => {
                    give_back(app, &opened);
                    return Err(e);
                }
            };
            let what = What::Ask {
                path,
                kind,
                at,
                new_name,
                query: None,
                revision: 0,
            };
            wait(what, opened)
        }
        "quality" => {
            let path = sandbox.resolve(text(call, "path"))?;
            if !path.exists() {
                return Err(format!(
                    "there is no '{}' in the project",
                    text(call, "path")
                ));
            }
            let scope = path
                .strip_prefix(sandbox.root())
                .unwrap_or(Path::new(""))
                .to_path_buf();
            let (tx, reply) = mpsc::channel();
            let (root, about, ctx) = (
                sandbox.root().to_path_buf(),
                scope.clone(),
                app.egui_ctx().clone(),
            );
            std::thread::Builder::new()
                .name("codigo-agent-quality".into())
                .spawn(move || {
                    let never = AtomicBool::new(false);
                    let progress = Arc::new(codigo_quality::Progress::default());
                    let report = codigo_quality::analyze_scope(&root, &about, &never, &progress);
                    let _ = tx.send(report);
                    ctx.request_repaint();
                })
                .map_err(|e| format!("could not start the analysis: {e}"))?;
            wait(What::Quality { scope, reply }, Vec::new())
        }
        _ => Begin::Files,
    })
}

/// The file a call names, which has to exist.
fn file(sandbox: &Sandbox, call: &Call) -> Result<PathBuf, String> {
    let name = text(call, "path");
    if name.is_empty() {
        return Err(format!("{} needs a path", call.name));
    }
    let path = sandbox.resolve(name)?;
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("there is no file '{name}' in the project"))
    }
}

/// Have `path` open without taking the person away from what they are looking at. Returns what
/// has to be closed again.
fn borrow(app: &mut App, path: &Path) -> Result<Vec<PathBuf>, String> {
    if tab_for(app, path).is_some() {
        return Ok(Vec::new());
    }
    let (here, home, focus) = (
        app.active_doc().map(codigo_engine::Document::id),
        app.home,
        app.focus_editor,
    );
    let opened = app.open_path(path, None, false);
    go_back(app, here);
    app.home = home;
    app.focus_editor = focus;
    if opened {
        Ok(vec![path.to_path_buf()])
    } else {
        Err("the editor cannot open that file as text".into())
    }
}

fn go_back(app: &mut App, here: Option<codigo_engine::DocId>) {
    if let Some(i) = here.and_then(|id| app.tabs.iter().position(|t| t.doc.id() == id)) {
        app.active = i;
    }
}

/// Close the files opened only for a call, unless the person has gone to one or it has changes.
fn give_back(app: &mut App, opened: &[PathBuf]) {
    for path in opened {
        let Some(i) = tab_for(app, path) else {
            continue;
        };
        let used = app.tabs.len() > 1 && i == app.active;
        if used || app.tabs.get(i).is_some_and(|t| t.doc.is_dirty()) {
            continue;
        }
        let (here, home, focus) = (
            app.active_doc().map(codigo_engine::Document::id),
            app.home,
            app.focus_editor,
        );
        app.close_tab_now(i);
        app.closed.pop();
        go_back(app, here);
        app.home = home;
        app.focus_editor = focus;
    }
}

/// `read_file`, `edit_file` and `write_file` on a file that is open.
fn open_file_call(app: &mut App, sandbox: &Sandbox, call: &Call) -> Result<Begin, String> {
    let name = text(call, "path").to_owned();
    // A path that is wrong gets its message from the file tools.
    let Some(i) = sandbox.resolve(&name).ok().and_then(|p| tab_for(app, &p)) else {
        return Ok(Begin::Files);
    };
    let Some(tab) = app.tabs.get_mut(i) else {
        return Ok(Begin::Files);
    };
    let unsaved = tab.doc.is_dirty();
    if !unsaved && call.name == "read_file" {
        return Ok(Begin::Files);
    }
    if tab.doc.conflict || (unsaved && tab.doc.changed_on_disk()) {
        if call.name != "read_file" {
            return Err(format!("{name} has unsaved changes in the editor and also changed on disk. Ask the person which one to keep."));
        }
    } else if !unsaved && tab.doc.changed_on_disk() {
        tab.doc
            .reload()
            .map_err(|e| format!("{name}: {}", App::error_text(&e)))?;
    }
    let now = tab.doc.buffer().text();
    if call.name == "read_file" {
        let line = |n| number(call, n).and_then(|n| u64::try_from(n).ok());
        return Ok(Begin::Done(Done::ok(format!(
            "(This is the text in the editor; the person has not saved it yet.)\n{}",
            numbered(&now, line("start_line"), line("end_line"))
        ))));
    }
    let said = if call.name == "edit_file" {
        let (Some(old), Some(new)) = (call.str("old_text"), call.str("new_text")) else {
            return Err("edit_file needs path, old_text and new_text".into());
        };
        let (range, new) = replacement(&name, &now, old, new)?;
        let chars = |to: usize| now.get(..to).map_or(0, |t| t.chars().count());
        let edit = Edit::new(chars(range.start)..chars(range.end), new.clone());
        let mut made = false;
        tab.doc.apply(|b| {
            let changes = b.apply_edits(vec![edit]);
            made = changes.is_some();
            changes.unwrap_or_default()
        });
        if !made {
            return Err(format!("{name}: the edit does not fit the file"));
        }
        edited(&name, old, &new)
    } else {
        let content = call
            .str("content")
            .ok_or("write_file needs path and content")?;
        if content.len() > MAX_WRITE {
            return Err("the file is too big to write in one call".into());
        }
        tab.doc.apply(|b| b.replace_all_text(content));
        format!("Replaced {name} ({} lines)", content.lines().count())
    };
    tab.view.reveal = false;
    if unsaved {
        return Ok(Begin::Done(Done::ok(format!(
            "{said}. The person already had unsaved changes in it, so this is in the editor and not on disk; save_file writes both."
        ))));
    }
    save(app, i)?;
    Ok(Begin::Done(Done::ok(said)))
}

/// The biggest file written in one call, as for the file tools.
const MAX_WRITE: usize = 1024 * 1024;

/// Save the tab as it is: none of the tidying the person's own save does, which would change lines
/// nobody asked to change.
fn save(app: &mut App, i: usize) -> Result<(), String> {
    let Some(tab) = app.tabs.get_mut(i) else {
        return Err("that file is not open any more".into());
    };
    tab.doc.save().map_err(|e| {
        format!(
            "the change is in the editor but could not be saved: {}",
            App::save_error(&e)
        )
    })?;
    if let Some(path) = tab.doc.path().map(Path::to_path_buf) {
        app.lsp.saved(&path);
        app.load_marks(path);
    }
    app.refresh_git();
    Ok(())
}

fn show(app: &mut App, sandbox: &Sandbox, call: &Call) -> Result<Done, String> {
    let path = file(sandbox, call)?;
    let line = number(call, "line").map(|n| n.saturating_sub(1));
    if !app.open_path(&path, line, false) {
        return Err("the editor cannot open that file as text".into());
    }
    if let (Some(first), Some(last)) = (line, number(call, "end_line")) {
        // A big file is still being read; it opens at its line.
        if tab_for(app, &path) == Some(app.active) {
            if let Some(tab) = app.tabs.get_mut(app.active) {
                tab.doc.navigate(|b| {
                    let end = b.line_count().saturating_sub(1);
                    let (a, z) = (
                        first.min(end),
                        last.saturating_sub(1).clamp(first.min(end), end),
                    );
                    let range = Selection::new(b.line_start(a), b.line_end(z));
                    b.set_selections(Selections::single(range));
                });
                tab.view.reveal = true;
            }
        }
    }
    let at = line.map_or_else(String::new, |l| format!(" at line {}", l + 1));
    Ok(Done::ok(format!("Showing {}{at}", text(call, "path"))))
}

/// Where `name` is written on the line a call gives, as a char offset in the file.
fn find_name(app: &App, path: &Path, call: &Call) -> Result<usize, String> {
    let (Some(line), name) = (number(call, "line").filter(|l| *l > 0), text(call, "name")) else {
        return Err("give the line the name is on, from 1".into());
    };
    if name.is_empty() {
        return Err("give the name, as written on that line".into());
    }
    let tab = tab_for(app, path)
        .and_then(|i| app.tabs.get(i))
        .ok_or("the file is still opening; try again")?;
    let b = tab.doc.buffer();
    if line > b.line_count() {
        return Err(format!("the file has {} lines", b.line_count()));
    }
    let written = b.line_text(line - 1);
    let column = whole_word(&written, name).ok_or_else(|| {
        format!(
            "'{name}' is not on line {line}, which reads: {}",
            written.trim()
        )
    })?;
    Ok(b.line_start(line - 1) + column)
}

/// The char column of `name` in `line`: on its own if it is there, else inside a longer word.
fn whole_word(line: &str, name: &str) -> Option<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let alone = |at: usize| {
        let before = line.get(..at).and_then(|s| s.chars().next_back());
        let after = line.get(at + name.len()..).and_then(|s| s.chars().next());
        !before.is_some_and(word) && !after.is_some_and(word)
    };
    let at = line
        .match_indices(name)
        .map(|(at, _)| at)
        .find(|at| alone(*at))
        .or_else(|| line.find(name))?;
    line.get(..at).map(|s| s.chars().count())
}

/// Look at `work` again: its answer, once there is one.
pub fn step(app: &mut App, work: &mut Work) -> Option<Done> {
    let done = match advance(app, work) {
        Ok(None) => return None,
        Ok(Some(done)) => done,
        Err(e) => Done::err(e),
    };
    give_back(app, &std::mem::take(&mut work.opened));
    Some(done)
}

/// Leave `work` unfinished.
pub fn abandon(app: &mut App, work: &Work) {
    give_back(app, &work.opened);
}

fn advance(app: &mut App, work: &mut Work) -> Result<Option<Done>, String> {
    let late = work.since.elapsed() > SERVER_PATIENCE;
    match &mut work.what {
        What::Quality { scope, reply } => match reply.try_recv() {
            Ok(report) => {
                let said = quality(&report);
                // The panel shows the same, unless another folder was opened meanwhile.
                let same = app
                    .project
                    .as_ref()
                    .and_then(|p| p.root.canonicalize().ok());
                if same.as_deref() == Some(work.sandbox.root()) && !app.quality.running {
                    app.quality.scope = (!scope.as_os_str().is_empty()).then(|| scope.clone());
                    app.quality.report = Some(report);
                }
                Ok(Some(Done::ok(said)))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err("the analysis stopped".into()),
        },
        What::Problems { path, seen, nudged } => {
            if let Some(path) = path.as_deref() {
                if !here(app, path)? {
                    return Ok(None);
                }
                if !server_ready(app, path, late)? {
                    return Ok(None);
                }
                if !*nudged {
                    *nudged = true;
                    if tab_for(app, path)
                        .and_then(|i| app.tabs.get(i))
                        .is_some_and(|t| !t.doc.is_dirty())
                    {
                        app.lsp.saved(path);
                    }
                    *seen = (app.lsp.generation(), Instant::now());
                }
            }
            let busy = app.lsp.has_pending_changes()
                || app.lsp.statuses().iter().any(|s| {
                    matches!(s.state, ServerState::Starting | ServerState::Ready(Some(_)))
                });
            if busy || app.lsp.generation() != seen.0 {
                *seen = (app.lsp.generation(), Instant::now());
            }
            if seen.1.elapsed() < QUIET && !late {
                return Ok(None);
            }
            Ok(Some(Done::ok(problems(
                app,
                &work.sandbox,
                path.as_deref(),
                busy,
            ))))
        }
        What::Ask {
            path,
            kind,
            at,
            new_name,
            query,
            revision,
        } => {
            if !here(app, path)? || !server_ready(app, path, late)? {
                return Ok(None);
            }
            let Some(asked) = query else {
                let Some(tab) = tab_for(app, path).and_then(|i| app.tabs.get(i)) else {
                    return Err("the file was closed".into());
                };
                *revision = tab.doc.buffer().revision();
                let result = match kind {
                    QueryKind::Symbols => app.lsp.symbols(&tab.doc),
                    QueryKind::Rename => app.lsp.rename(&tab.doc, *at, new_name),
                    QueryKind::Format => {
                        let (size, spaces) = match tab.doc.buffer().indent {
                            Indent::Tabs => (tab.doc.buffer().tab_width, false),
                            Indent::Spaces(n) => (n, true),
                        };
                        let size = u32::try_from(size).unwrap_or(4);
                        app.lsp.format(&tab.doc, size, spaces)
                    }
                    _ => app.lsp.query(&tab.doc, *at, *kind),
                };
                match result {
                    Ok(q) => *query = Some(q),
                    Err(QueryError::NotReady) if !late => {}
                    Err(_) => return Err("the language server is not answering".into()),
                }
                return Ok(None);
            };
            let Some(reply) = asked.poll() else {
                return if late {
                    Err("the language server took too long to answer".into())
                } else {
                    Ok(None)
                };
            };
            let answer = match reply {
                Ok(answer) => answer,
                // Servers say this while they are still reading the project.
                Err(no) if no.again && !late => {
                    *query = None;
                    return Ok(None);
                }
                Err(no) => {
                    return Err(format!(
                        "the language server could not answer: {}",
                        no.message
                    ))
                }
            };
            let changes = match answer {
                Answer::Edits(changes) => changes,
                other => return Ok(Some(Done::ok(answered(app, &work.sandbox, other)))),
            };
            let same = tab_for(app, path)
                .and_then(|i| app.tabs.get(i))
                .is_some_and(|t| t.doc.buffer().revision() == *revision);
            if !same {
                return Err("the text changed while the server was working; try again".into());
            }
            let changes: Vec<FileChange> = changes
                .into_iter()
                .filter(|c| !c.edits.is_empty())
                .collect();
            if changes.is_empty() {
                return Ok(Some(Done::ok(if *kind == QueryKind::Format {
                    "It was already formatted"
                } else {
                    "There was nothing to change"
                })));
            }
            if let Some(out) = changes.iter().find(|c| !inside(&work.sandbox, &c.path)) {
                return Err(format!(
                    "that would also change {}, outside the project, so nothing was changed",
                    out.path.display()
                ));
            }
            for change in &changes {
                let opened = borrow(app, &change.path)?;
                work.opened.extend(opened);
            }
            work.what = What::Change(changes);
            Ok(None)
        }
        What::Change(changes) => {
            for change in changes.iter() {
                if !here(app, &change.path)? {
                    return Ok(None);
                }
            }
            let clean: Vec<PathBuf> = changes
                .iter()
                .filter(|c| {
                    tab_for(app, &c.path)
                        .and_then(|i| app.tabs.get(i))
                        .is_some_and(|t| !t.doc.is_dirty())
                })
                .map(|c| c.path.clone())
                .collect();
            let made = make_changes(app, std::mem::take(changes));
            let mut said = format!(
                "Changed {} places in {} files:",
                made.places,
                made.files.len()
            );
            for path in &made.files {
                said.push_str(&format!("\n{}", work.sandbox.relative(path)));
                if clean.contains(path) {
                    if let Some(i) = tab_for(app, path) {
                        save(app, i)?;
                    }
                } else {
                    said.push_str(" (not saved: the person has unsaved changes in it)");
                }
            }
            if made.skipped > 0 {
                said.push_str(&format!("\n{} files could not be changed", made.skipped));
            }
            Ok(Some(Done::ok(said)))
        }
    }
}

fn inside(sandbox: &Sandbox, path: &Path) -> bool {
    path.canonicalize()
        .is_ok_and(|p| p.starts_with(sandbox.root()))
}

/// Whether `path` is open now, rather than still being read.
fn here(app: &App, path: &Path) -> Result<bool, String> {
    if tab_for(app, path).is_some() {
        return Ok(true);
    }
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if app.opening.iter().any(|o| o.path == path) {
        Ok(false)
    } else {
        Err("the file was closed, or the editor cannot open it as text".into())
    }
}

/// Whether the language server of an open file can be asked. `late` stops the waiting.
fn server_ready(app: &App, path: &Path, late: bool) -> Result<bool, String> {
    let Some(tab) = tab_for(app, path).and_then(|i| app.tabs.get(i)) else {
        return Err("the file was closed".into());
    };
    if !app.lsp.enabled() {
        return Err(
            "language servers are turned off in Preferences; use search and run_command instead"
                .into(),
        );
    }
    let language = tab.doc.language();
    if !app.lsp.handles(&tab.doc) {
        return Err(format!(
            "there is no language server for {} files; use search and run_command instead",
            language.name
        ));
    }
    match app.lsp.status_for(language.id) {
        Some(s) => match s.state {
            ServerState::Ready(_) => Ok(true),
            ServerState::Missing(how) => Err(format!(
                "{} is not installed on this computer ({how}); use search and run_command instead",
                s.name
            )),
            ServerState::Failed(why) => Err(format!("{} does not run: {why}", s.name)),
            ServerState::Starting if late => Err(format!("{} is still starting", s.name)),
            ServerState::Starting => Ok(false),
        },
        None if late => Err("the language server did not start".into()),
        None => Ok(false),
    }
}

// --- What the answers say ------------------------------------------------------------------------

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// What the person has in front of them.
pub fn state(app: &App) -> Value {
    let Some(project) = &app.project else {
        return json!({
            "project": null,
            "note": "No folder is open in Código. The person has to open the project's folder first.",
        });
    };
    let inside = |p: &Path| {
        p.strip_prefix(&project.root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
    };
    let open: Vec<Value> = app
        .tabs
        .iter()
        .take(LISTED)
        .map(|t| match t.doc.path() {
            Some(p) => match inside(p) {
                Some(p) => json!({ "path": p, "unsaved": t.doc.is_dirty() }),
                None => {
                    json!({ "outside_the_project": p.file_name().map(|n| n.to_string_lossy()) })
                }
            },
            None => json!({ "untitled": true }),
        })
        .collect();
    let mut out = json!({
        "project": project.root.display().to_string(),
        "open_files": open,
        "problems": { "errors": app.lsp.totals().errors, "warnings": app.lsp.totals().warnings },
    });
    let editing = app.active_doc().filter(|_| !app.home).and_then(|doc| {
        let path = inside(doc.path()?)?;
        let b = doc.buffer();
        let caret = b.primary();
        let (line, column) = b.line_col(caret.head);
        let mut v = json!({
            "path": path, "language": doc.language().name, "lines": b.line_count(),
            "line": line + 1, "column": column + 1,
        });
        if caret.start() != caret.end() {
            let end = caret.end().min(caret.start().saturating_add(SELECTION));
            if let Some(v) = v.as_object_mut() {
                v.insert(
                    "selected".into(),
                    json!({
                        "from_line": b.line_of(caret.start()) + 1,
                        "to_line": b.line_of(caret.end()) + 1,
                        "text": b.slice(caret.start()..end),
                        "cut": end < caret.end(),
                    }),
                );
            }
        }
        Some(v)
    });
    if let Some(out) = out.as_object_mut() {
        if let Some(editing) = editing {
            out.insert("editing".into(), editing);
        }
        if let Some(git) = &project.git {
            let mut changed: Vec<String> = git
                .changed_files()
                .filter_map(|(p, s)| Some(format!("{} ({s:?})", inside(p)?.trim())))
                .collect();
            changed.sort();
            let more = changed.len().saturating_sub(LISTED);
            changed.truncate(LISTED);
            out.insert(
                "git".into(),
                json!({ "branch": git.branch, "changed_files": changed, "more_changed": more }),
            );
        }
        let servers: Vec<Value> = app
            .lsp
            .statuses()
            .into_iter()
            .map(|s| {
                let state = match s.state {
                    ServerState::Starting => "starting".to_owned(),
                    ServerState::Ready(None) => "ready".to_owned(),
                    ServerState::Ready(Some(doing)) => format!("working: {doing}"),
                    ServerState::Missing(_) => "not installed".to_owned(),
                    ServerState::Failed(why) => format!("failed: {why}"),
                };
                json!({ "name": s.name, "state": state })
            })
            .collect();
        out.insert("language_servers".into(), json!(servers));
    }
    out
}

/// The errors in the project the servers know of now, for a last look when the work is done.
pub fn errors(app: &App) -> Option<String> {
    let sandbox = Sandbox::new(&app.project.as_ref()?.root)?;
    let list: Vec<String> = app
        .lsp
        .problems()
        .iter()
        .filter(|p| p.severity == Severity::Error)
        .filter(|p| p.path.starts_with(sandbox.root()))
        .take(LISTED)
        .map(|p| problem(&sandbox, p))
        .collect();
    (!list.is_empty()).then(|| list.join("\n"))
}

fn problem(sandbox: &Sandbox, p: &codigo_engine::Problem) -> String {
    let severity = if p.severity == Severity::Error {
        "error"
    } else {
        "warning"
    };
    let source = p
        .source
        .as_deref()
        .map_or_else(String::new, |s| format!(" [{s}]"));
    let path = sandbox.relative(&p.path);
    format!("{path}:{}: {severity}: {}{source}", p.line + 1, p.message)
}

fn problems(app: &App, sandbox: &Sandbox, only: Option<&Path>, busy: bool) -> String {
    let only = only.map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
    let all: Vec<_> = app
        .lsp
        .problems()
        .into_iter()
        .filter(|p| p.path.starts_with(sandbox.root()))
        .filter(|p| only.as_ref().is_none_or(|o| &p.path == o))
        .collect();
    let mut out = if all.is_empty() {
        if only.is_none() && app.lsp.statuses().is_empty() {
            "No language server has looked at anything yet: give a path, or build with run_command."
                .to_owned()
        } else {
            "No problems.".to_owned()
        }
    } else {
        let lines: Vec<String> = all
            .iter()
            .take(LISTED)
            .map(|p| problem(sandbox, p))
            .collect();
        lines.join("\n")
    };
    if all.len() > LISTED {
        out.push_str(&format!("\n… and {} more", all.len() - LISTED));
    }
    if busy {
        out.push_str("\n(The language server is still working, so there may be more.)");
    }
    out
}

fn answered(app: &App, sandbox: &Sandbox, answer: Answer) -> String {
    match answer {
        Answer::Places(p) | Answer::References(p) => places(app, sandbox, &p),
        Answer::Hover(text) => text.unwrap_or_else(|| "The server knows nothing about it.".into()),
        Answer::Symbols(s) => outline(&s),
        _ => "The server gave no answer.".into(),
    }
}

/// `path:line: the line`, one for each place.
fn places(app: &App, sandbox: &Sandbox, all: &[Place]) -> String {
    if all.is_empty() {
        return "None found.".into();
    }
    let mut read: std::collections::HashMap<&Path, Option<String>> = Default::default();
    let mut out: Vec<String> = Vec::new();
    for p in all.iter().take(LISTED) {
        let body = read.entry(&p.path).or_insert_with(|| {
            if let Some(tab) = tab_for(app, &p.path).and_then(|i| app.tabs.get(i)) {
                return Some(tab.doc.buffer().text());
            }
            let small = std::fs::metadata(&p.path).is_ok_and(|m| m.len() <= PEEK);
            small
                .then(|| std::fs::read_to_string(&p.path).ok())
                .flatten()
        });
        let line = body
            .as_deref()
            .and_then(|b| b.lines().nth(p.line))
            .unwrap_or_default();
        let line: String = line.trim().chars().take(200).collect();
        out.push(format!(
            "{}:{}: {line}",
            sandbox.relative(&p.path),
            p.line + 1
        ));
    }
    if all.len() > LISTED {
        out.push(format!("… and {} more", all.len() - LISTED));
    }
    out.join("\n")
}

fn outline(all: &[Symbol]) -> String {
    if all.is_empty() {
        return "The server sees no parts in it.".into();
    }
    let mut out: Vec<String> = all
        .iter()
        .take(LISTED * 4)
        .map(|s| {
            let detail = s
                .detail
                .as_deref()
                .map_or_else(String::new, |d| format!(" {d}"));
            format!(
                "{}{}: {} {}{detail}",
                "  ".repeat(s.depth.min(12)),
                s.line + 1,
                part(s.kind),
                s.name
            )
        })
        .collect();
    if all.len() > LISTED * 4 {
        out.push(format!("… and {} more", all.len() - LISTED * 4));
    }
    out.join("\n")
}

/// The protocol's `SymbolKind` in words.
fn part(kind: u32) -> &'static str {
    match kind {
        2 | 3 => "module",
        5 => "class",
        6 => "method",
        7 | 8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "variant",
        23 => "struct",
        26 => "type parameter",
        _ => "part",
    }
}

fn quality(report: &codigo_quality::Report) -> String {
    let mut out = format!(
        "Gate: {:?}. {} findings in {} files and {} lines.",
        report.gate(),
        report.findings.len(),
        report.files,
        report.lines
    );
    for f in report.findings.iter().take(LISTED) {
        let rule = f.finding.rule;
        let title = rule
            .title
            .replace("{}", f.finding.detail.as_deref().unwrap_or_default());
        out.push_str(&format!(
            "\n{}:{}: {:?}: {title}. {}",
            f.path.to_string_lossy().replace('\\', "/"),
            f.finding.line + 1,
            f.finding.severity,
            rule.advice
        ));
    }
    if report.findings.len() > LISTED {
        out.push_str(&format!(
            "\n… and {} more; give a path to see the rest",
            report.findings.len() - LISTED
        ));
    }
    out
}

#[cfg(test)]
#[path = "desk_tests.rs"]
pub(crate) mod tests;
