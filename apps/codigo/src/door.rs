// SPDX-License-Identifier: MIT OR Apache-2.0
//! Agents outside Código (Claude Desktop, Claude Code, another editor) working in the open window
//! over MCP, with the assistant's own tools.
//!
//! `codigo --mcp` is the pipe such an agent starts; `nodalia_assistant::live` is the listening
//! end, shared by every Nodalia app: closed until the person lets agents in, on the loopback
//! address only, with a new secret each time. The person's choices rule here too: the project
//! folder is the limit, and what "Ask before" says waits for a yes in the assistant's panel, where
//! every step shows.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use codigo_ai::agent::Call;
use codigo_ai::tools::{self, Done, Policy, Risk, Sandbox};
use nodalia_assistant::live::{Live, ARGUMENT};
use nodalia_assistant::settings::Store;
use nodalia_assistant::{Host, ToolSpec};
use serde_json::{json, Value};

use crate::ai_ui::{self, Pending};
use crate::app::{App, NAME};
use crate::desk::{self, Begin, Work};

/// The machine name the pipe and the window meet by.
pub const APP: &str = "codigo";
/// An agent's program gives up on a call after two minutes, so a long one answers before.
const SAY_SOMETHING: Duration = Duration::from_secs(90);
/// How long an answer nobody has come for is kept.
const KEPT: Duration = Duration::from_secs(600);
/// An answer older than this says so.
const OLD: Duration = Duration::from_secs(30);
/// How often the settings the Nodalia apps share are looked at for a change made elsewhere.
const LOOK: Duration = Duration::from_secs(2);

/// The state of the door: whether it is open, and what came through it.
pub struct Door {
    store: Store,
    /// The person lets agents on this computer in.
    pub agents: bool,
    live: Option<Live>,
    /// Listening failed; not tried again until the choice changes.
    failed: bool,
    looked: Instant,
    jobs: Vec<Job>,
    /// A step that waits for the person's yes.
    pub asking: Option<Pending>,
    made: u64,
}

/// One call on its way, found again by what was asked: an agent told that something is still
/// running asks the same again.
struct Job {
    call: Call,
    /// When it was last asked for, and when it ended once it has.
    since: Instant,
    stage: Stage,
}

enum Stage {
    /// Waits for its turn to be put to the person.
    Queued(Risk),
    Asking(mpsc::Receiver<bool>),
    /// The files tools at work, off the window's thread.
    Files(mpsc::Receiver<Done>, Arc<AtomicBool>),
    Editor(Box<Work>),
    Finished(Done),
}

impl Door {
    pub fn new() -> Door {
        Door::with(Store::for_app(APP))
    }

    fn with(mut store: Store) -> Door {
        let agents = store.load().agents;
        Door {
            store,
            agents,
            live: None,
            failed: false,
            looked: Instant::now(),
            jobs: Vec::new(),
            asking: None,
            made: 0,
        }
    }

    /// Whether an agent's step is running or waiting for a yes.
    pub fn working(&self) -> bool {
        self.jobs
            .iter()
            .any(|j| !matches!(j.stage, Stage::Finished(_)))
    }

    /// Keep the person's choice, for every Nodalia app.
    pub fn save(&mut self) -> std::io::Result<()> {
        let mut settings = self.store.load();
        settings.agents = self.agents;
        self.failed = false;
        self.store.save(&settings)
    }
}

/// What the person pastes into an agent's MCP settings to add Código.
pub fn setup() -> Option<String> {
    // Inside an AppImage the program is a mount that is gone when Código closes.
    let program = std::env::var_os("APPIMAGE")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok())?;
    let setup = json!({ "mcpServers": {
        APP: { "command": program.to_string_lossy(), "args": [ARGUMENT] },
    }});
    serde_json::to_string_pretty(&setup).ok()
}

/// Answer the agents. Called once a frame.
pub fn poll(app: &mut App) {
    if app.door.looked.elapsed() > LOOK {
        app.door.looked = Instant::now();
        if let Some(settings) = app.door.store.reload_if_changed() {
            app.door.agents = settings.agents;
        }
    }
    if !app.door.agents {
        if app.door.live.take().is_some() {
            stop(app);
            app.door.jobs.clear();
        }
        return;
    }
    if app.door.live.is_none() && !app.door.failed {
        let ctx = app.egui_ctx().clone();
        let wake = Arc::new(move || ctx.request_repaint());
        match Live::start(APP, env!("CARGO_PKG_VERSION"), wake) {
            Ok(live) => app.door.live = Some(live),
            Err(e) => {
                tracing::warn!("agents cannot reach Código: {e}");
                app.door.failed = true;
            }
        }
    }
    let Some(mut live) = app.door.live.take() else {
        return;
    };
    if live.poll(&mut Desk { app }) {
        app.egui_ctx().request_repaint();
    }
    app.door.live = Some(live);
    // One nobody waits for any more goes on to its end all the same.
    let mut jobs = std::mem::take(&mut app.door.jobs);
    for job in &mut jobs {
        advance(app, job);
    }
    jobs.retain(|j| !matches!(j.stage, Stage::Finished(_)) || j.since.elapsed() < KEPT);
    app.door.jobs = jobs;
    if app.door.working() {
        app.egui_ctx().request_repaint_after(desk::LOOK_AGAIN);
    }
}

/// Stop what the agents have running and refuse what they ask.
pub fn stop(app: &mut App) {
    if let Some(asked) = app.door.asking.take() {
        asked.answer(false);
    }
    let mut ended = Vec::new();
    for job in &mut app.door.jobs {
        match &job.stage {
            Stage::Files(_, cancel) => cancel.store(true, Ordering::Relaxed),
            Stage::Queued(_) | Stage::Editor(_) => {
                let done = Done::err("stopped by the person");
                ai_ui::step_ended(&mut app.ai, &job.call.id, &done);
                let before = std::mem::replace(&mut job.stage, Stage::Finished(done));
                if let Stage::Editor(work) = before {
                    ended.push(work);
                }
            }
            Stage::Asking(_) | Stage::Finished(_) => {}
        }
    }
    for work in ended {
        desk::abandon(app, &work);
    }
}

/// How much Código does for an agent before it asks. Someone who does not let the assistant work
/// on its own does not let a program outside do it either.
fn policy(app: &App) -> Policy {
    if app.settings.ai_agent {
        ai_ui::policy(app)
    } else {
        Policy::Careful
    }
}

fn sandbox(app: &App) -> Result<Sandbox, String> {
    let root = &app
        .project
        .as_ref()
        .ok_or("No folder is open in Código. Ask the person to open the project's folder.")?
        .root;
    Sandbox::new(root).ok_or_else(|| "The project's folder cannot be read.".into())
}

/// Start the work of a call that needs no yes, or has it.
fn run(app: &mut App, call: &Call) -> Stage {
    let sandbox = match sandbox(app) {
        Ok(s) => s,
        Err(e) => return Stage::Finished(Done::err(e)),
    };
    match desk::begin(app, &sandbox, call) {
        Begin::Done(done) => Stage::Finished(done),
        Begin::Wait(work) => Stage::Editor(work),
        Begin::Files => {
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let (call, stop, ctx) = (call.clone(), cancel.clone(), app.egui_ctx().clone());
            let spawned = std::thread::Builder::new()
                .name("codigo-agent-files".into())
                .spawn(move || {
                    let _ = tx.send(sandbox.exec(&call, &stop));
                    ctx.request_repaint();
                });
            match spawned {
                Ok(_) => Stage::Files(rx, cancel),
                Err(e) => Stage::Finished(Done::err(format!("could not start it: {e}"))),
            }
        }
    }
}

fn first(app: &mut App, call: &Call) -> Stage {
    if let Err(e) = sandbox(app) {
        return Stage::Finished(Done::err(e));
    }
    match tools::risk(call) {
        Risk::Blocked => Stage::Finished(Done::err(
            "that command is refused: it could destroy the computer's files",
        )),
        risk if policy(app).asks(risk) => Stage::Queued(risk),
        _ => run(app, call),
    }
}

/// Move a call on as far as it goes now.
fn advance(app: &mut App, job: &mut Job) {
    let next = match &mut job.stage {
        Stage::Finished(_) => return,
        Stage::Queued(risk) => {
            if app.door.asking.is_some() || app.ai.approval.is_some() {
                return;
            }
            let (pending, answer) = Pending::new(job.call.clone(), *risk);
            app.door.asking = Some(pending);
            app.assistant_open = true;
            app.ai.scroll_down = true;
            Stage::Asking(answer)
        }
        Stage::Asking(answer) => match answer.try_recv() {
            Ok(true) => run(app, &job.call),
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(false) | Err(mpsc::TryRecvError::Disconnected) => Stage::Finished(Done::err(
                "the person did not allow this. Do not retry it; do something else or ask them.",
            )),
        },
        Stage::Files(reply, _) => match reply.try_recv() {
            Ok(done) => {
                if let Some(path) = &done.changed {
                    app.file_written_by_assistant(path);
                    app.project_changed_by_assistant();
                } else if job.call.name == "run_command" {
                    app.project_changed_by_assistant();
                }
                Stage::Finished(done)
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Stage::Finished(Done::err("it stopped without an answer"))
            }
        },
        Stage::Editor(work) => match desk::step(app, work) {
            Some(done) => Stage::Finished(done),
            None => return,
        },
    };
    job.stage = next;
    if let Stage::Finished(done) = &job.stage {
        ai_ui::step_ended(&mut app.ai, &job.call.id, done);
        job.since = Instant::now();
    }
}

/// Código as `nodalia_assistant` sees it.
struct Desk<'a> {
    app: &'a mut App,
}

fn ours(tool: &str) -> bool {
    tools::all_specs().iter().any(|s| s.name == tool)
}

impl Host for Desk<'_> {
    fn app_name(&self) -> &str {
        NAME
    }

    fn guide(&self) -> String {
        "Código is a code editor and this is the project whose folder the person has open. Paths are relative to that folder and nothing outside it can be reached. Read before you change; edit_file replaces text that appears exactly once. For names in code use look_up and rename_symbol before search and repeated edits. After changing code look at problems, then build and test with run_command. A file with the person's unsaved changes is read and edited as it is in the editor; its edits stay unsaved until save_file. Some steps wait for the person's yes in the window. When an answer says something is still running, make the same call again to get its result.".into()
    }

    fn context(&mut self) -> Result<Value, String> {
        Ok(desk::state(self.app))
    }

    fn tools(&self) -> Vec<ToolSpec> {
        tools::all_specs()
            .into_iter()
            .map(|s| ToolSpec {
                read_only: s.name != "run_command"
                    && tools::risk(&Call {
                        id: String::new(),
                        name: s.name.into(),
                        args: Value::Null,
                    }) == Risk::Read,
                name: s.name.into(),
                description: s.description.into(),
                schema: s.schema,
                visual: false,
            })
            .collect()
    }

    fn ready(&mut self, tool: &str, input: &Value) -> bool {
        if !ours(tool) {
            return true;
        }
        let mut jobs = std::mem::take(&mut self.app.door.jobs);
        let at = jobs
            .iter()
            .position(|j| j.call.name == tool && &j.call.args == input);
        let at = at.unwrap_or_else(|| {
            self.app.door.made += 1;
            let call = Call {
                id: format!("agent-{}", self.app.door.made),
                name: tool.into(),
                args: input.clone(),
            };
            ai_ui::step_began(&mut self.app.ai, &call);
            let stage = first(self.app, &call);
            if let Stage::Finished(done) = &stage {
                ai_ui::step_ended(&mut self.app.ai, &call.id, done);
            }
            jobs.push(Job {
                call,
                since: Instant::now(),
                stage,
            });
            jobs.len() - 1
        });
        let ready = jobs.get_mut(at).is_none_or(|job| {
            advance(self.app, job);
            matches!(job.stage, Stage::Finished(_)) || job.since.elapsed() > SAY_SOMETHING
        });
        jobs.append(&mut self.app.door.jobs);
        self.app.door.jobs = jobs;
        ready
    }

    fn call(&mut self, tool: &str, input: &Value) -> Result<Value, String> {
        let jobs = &mut self.app.door.jobs;
        let at = jobs
            .iter()
            .position(|j| j.call.name == tool && &j.call.args == input)
            .ok_or_else(|| format!("there is no tool called '{tool}'"))?;
        let waits = match jobs.get(at).map(|j| &j.stage) {
            Some(Stage::Finished(_)) => None,
            Some(Stage::Queued(_) | Stage::Asking(_)) => Some("Código is asking the person to allow this, and they have not answered yet. Make the same call again to go on waiting."),
            _ => Some("This is still running. Make the same call again to get its result."),
        };
        if let Some(waits) = waits {
            if let Some(job) = jobs.get_mut(at) {
                job.since = Instant::now();
            }
            return Ok(json!(waits));
        }
        let job = jobs.remove(at);
        // What it found may no longer be so.
        let age = Some(job.since.elapsed())
            .filter(|a| *a > OLD)
            .map_or_else(String::new, |a| {
                format!(
                    "(It ended {} seconds ago. Call again to do it anew.)\n",
                    a.as_secs()
                )
            });
        match job.stage {
            Stage::Finished(done) if done.error => Err(age + &done.text),
            Stage::Finished(done) => Ok(json!(age + &done.text)),
            _ => Err("it is not finished".into()),
        }
    }

    fn review(&mut self) -> Option<String> {
        desk::errors(self.app)
    }

    fn undo_depth(&mut self) -> usize {
        0
    }

    fn undo(&mut self, _steps: usize) -> Result<(), String> {
        Err("each file has its own undo in the editor".into())
    }
}

#[cfg(test)]
#[path = "door_tests.rs"]
mod tests;
