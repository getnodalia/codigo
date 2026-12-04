// SPDX-License-Identifier: MIT OR Apache-2.0
//! The assistant at work: it reads, edits and runs commands in the project until the job is done.
//!
//! One run is a loop. The model answers with some text and, when it wants to act, tool calls; each
//! call is run (after asking the person only when it is risky, or when the person asked to be
//! asked) and its result goes back, until the model answers with no more calls. Providers that
//! cannot call tools get one plain answer instead.
//!
//! The loop knows nothing about windows. It reports what happens through a [`Host`], which also
//! answers the questions and says when the person pressed Stop.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::chat::{endpoint, fit, post, Message, Request, Role, MAX_INPUT};
use crate::safety;
use crate::tools::{self, Kind, Workspace};
use crate::{Config, Error, Provider, Result};

/// The most rounds of tool calls in one run, so a confused model cannot work for ever.
pub const MAX_STEPS: usize = 60;
const MAX_TOKENS: u32 = 8192;
/// Old tool results are shortened once the conversation passes this much text.
const TRIM_AT: usize = MAX_INPUT * 3 / 2;

/// How much the person wants to be asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Approval {
    /// Works on its own; only what is hard to undo is asked.
    #[default]
    Auto,
    /// Edits go ahead; every command is asked.
    Commands,
    /// Every edit and every command is asked.
    Everything,
}

impl Approval {
    pub const ALL: [Approval; 3] = [Approval::Auto, Approval::Commands, Approval::Everything];

    pub fn id(self) -> &'static str {
        match self {
            Approval::Auto => "auto",
            Approval::Commands => "commands",
            Approval::Everything => "everything",
        }
    }

    pub fn from_id(id: &str) -> Approval {
        Approval::ALL
            .into_iter()
            .find(|a| a.id() == id)
            .unwrap_or_default()
    }
}

/// A line removed or added, for showing a change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

/// Something the agent did or said, in the order it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Words from the model.
    Say(String),
    /// The provider cannot call tools: the rest of the run is one plain answer.
    NoTools,
    /// A tool call began.
    Start {
        id: String,
        kind: Kind,
        title: String,
    },
    /// A tool call ended.
    Finish {
        id: String,
        ok: bool,
        summary: String,
        /// What the model was told, which is what the person can open to read.
        output: String,
        diff: Option<Diff>,
    },
}

/// What the person is asked to allow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub id: String,
    pub kind: Kind,
    pub title: String,
    /// Why it is being asked when the person did not ask to be asked about everything.
    pub reason: Option<&'static str>,
}

/// The window's side of a run.
pub trait Host {
    fn event(&self, event: Event);
    /// Block until the person decides; `false` for no, or when the run is stopped meanwhile.
    fn approve(&self, ask: &Ask) -> bool;
    fn stopped(&self) -> bool;
}

/// How the model is reached; the real one is HTTP, the tests' is a script.
pub trait Transport {
    fn send(&self, request: &Request) -> Result<Value>;
}

struct Http<'a> {
    key: Option<&'a str>,
}

impl Transport for Http<'_> {
    fn send(&self, request: &Request) -> Result<Value> {
        post(self.key, request)
    }
}

/// What one run needs.
pub struct Job<'a> {
    pub config: &'a Config,
    pub key: Option<&'a str>,
    /// The instruction when tools are available, and the one for a plain answer (a provider that
    /// cannot call tools, or no folder open).
    pub system: &'a str,
    pub plain_system: &'a str,
    /// The conversation so far, ending with what the person just asked.
    pub messages: &'a [Message],
    /// The project folder; without one the assistant can only talk.
    pub root: Option<PathBuf>,
    /// Open files with unsaved changes (path → text): read as they are, never overwritten.
    pub unsaved: HashMap<PathBuf, String>,
    pub approval: Approval,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Done,
    /// The model was still working when the rounds ran out.
    OutOfSteps,
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
struct Call {
    id: String,
    name: String,
    input: Value,
}

struct Outcome {
    id: String,
    content: String,
    is_error: bool,
}

enum Item {
    User(String),
    Assistant { text: String, calls: Vec<Call> },
    Results(Vec<Outcome>),
}

struct Step {
    text: String,
    calls: Vec<Call>,
}

pub fn run(job: &Job, host: &dyn Host) -> Result<Finish> {
    run_with(&Http { key: job.key }, job, host)
}

pub fn run_with(transport: &dyn Transport, job: &Job, host: &dyn Host) -> Result<Finish> {
    let kept = fit(job.messages);
    if kept.is_empty() {
        return Err(Error::Setup("write something to ask first".into()));
    }
    let mut items: Vec<Item> = kept
        .iter()
        .map(|m| match m.role {
            Role::User => Item::User(m.text.clone()),
            Role::Assistant => Item::Assistant {
                text: m.text.clone(),
                calls: Vec::new(),
            },
        })
        .collect();
    let workspace = Workspace {
        root: job.root.clone().unwrap_or_default(),
        unsaved: job.unsaved.clone(),
    };
    let mut with_tools = job.root.is_some();
    for step in 0..MAX_STEPS {
        if host.stopped() {
            return Ok(Finish::Stopped);
        }
        shorten_old_results(&mut items);
        let request = build(job, &items, with_tools)?;
        let value = match transport.send(&request) {
            Ok(v) => v,
            // A model that cannot call tools says so with a refusal; ask it the plain way.
            Err(Error::Api(_))
                if step == 0 && with_tools && job.config.provider != Provider::Anthropic =>
            {
                with_tools = false;
                host.event(Event::NoTools);
                continue;
            }
            Err(e) => return Err(e),
        };
        if host.stopped() {
            return Ok(Finish::Stopped);
        }
        let reply = read_step(job.config.provider, &value, step)?;
        if reply.text.trim().is_empty() && reply.calls.is_empty() {
            if step == 0 {
                return Err(Error::Unexpected("the answer was empty".into()));
            }
            return Ok(Finish::Done);
        }
        if !reply.text.trim().is_empty() {
            host.event(Event::Say(reply.text.clone()));
        }
        if reply.calls.is_empty() {
            return Ok(Finish::Done);
        }
        let mut results = Vec::new();
        for call in &reply.calls {
            if host.stopped() {
                return Ok(Finish::Stopped);
            }
            results.push(carry_out(&workspace, job.approval, call, host));
        }
        items.push(Item::Assistant {
            text: reply.text,
            calls: reply.calls,
        });
        items.push(Item::Results(results));
    }
    Ok(Finish::OutOfSteps)
}

/// Ask when needed, run the call and tell the window about it.
fn carry_out(ws: &Workspace, approval: Approval, call: &Call, host: &dyn Host) -> Outcome {
    let kind = tools::kind(&call.name);
    let title = tools::title(&call.name, &call.input);
    host.event(Event::Start {
        id: call.id.clone(),
        kind,
        title: title.clone(),
    });
    let risk = (kind == Kind::Run)
        .then(|| {
            safety::risk(
                call.input
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                &ws.root,
            )
        })
        .flatten();
    let asks = risk.is_some()
        || match approval {
            Approval::Auto => false,
            Approval::Commands => kind == Kind::Run,
            Approval::Everything => matches!(kind, Kind::Run | Kind::Edit | Kind::Write),
        };
    if asks
        && !host.approve(&Ask {
            id: call.id.clone(),
            kind,
            title,
            reason: risk,
        })
    {
        let content = if host.stopped() {
            "Stopped by the person.".to_owned()
        } else {
            "The person did not allow this. Do not try it again; carry on another way or say what you needed.".to_owned()
        };
        host.event(Event::Finish {
            id: call.id.clone(),
            ok: false,
            summary: "not allowed".into(),
            output: String::new(),
            diff: None,
        });
        return Outcome {
            id: call.id.clone(),
            content,
            is_error: true,
        };
    }
    let done = tools::execute(ws, &call.name, &call.input, &|| host.stopped());
    host.event(Event::Finish {
        id: call.id.clone(),
        ok: done.ok,
        summary: done.summary.clone(),
        output: done.content.clone(),
        diff: done.diff.map(|(removed, added)| Diff { removed, added }),
    });
    Outcome {
        id: call.id.clone(),
        content: done.content,
        is_error: !done.ok,
    }
}

/// When the conversation grows too long, old tool output is reduced to a note: the model has
/// already acted on it, and the newest results are the ones it still needs.
fn shorten_old_results(items: &mut [Item]) {
    let size = |i: &Item| match i {
        Item::User(t) => t.len(),
        Item::Assistant { text, calls } => {
            text.len()
                + calls
                    .iter()
                    .map(|c| c.input.to_string().len())
                    .sum::<usize>()
        }
        Item::Results(r) => r.iter().map(|o| o.content.len()).sum(),
    };
    let mut total: usize = items.iter().map(size).sum();
    for item in items.iter_mut() {
        if total <= TRIM_AT {
            break;
        }
        if let Item::Results(results) = item {
            for o in results.iter_mut() {
                if o.content.len() > 300 {
                    total -= o.content.len() - 40;
                    o.content = "[an earlier result, left out to save space]".into();
                }
            }
        }
    }
}

fn build(job: &Job, items: &[Item], with_tools: bool) -> Result<Request> {
    let model = job.config.model()?.to_owned();
    let (url, headers) = endpoint(job.config, job.key)?;
    let defs = tools::definitions();
    let system = if with_tools {
        job.system
    } else {
        job.plain_system
    };
    let body = match job.config.provider {
        Provider::Anthropic => {
            let messages: Vec<Value> = items.iter().filter_map(anthropic_message).collect();
            let mut body = json!({
                "model": model,
                "max_tokens": MAX_TOKENS,
                "system": system,
                "messages": messages,
            });
            if with_tools {
                body["tools"] = Value::Array(
                    defs.iter()
                        .map(|d| json!({"name": d.name, "description": d.description, "input_schema": d.schema}))
                        .collect(),
                );
            }
            body
        }
        Provider::OpenAi | Provider::Ollama | Provider::Custom => {
            let mut messages = vec![json!({"role": "system", "content": system})];
            for item in items {
                messages.extend(openai_messages(item));
            }
            let mut body = json!({"model": model, "messages": messages});
            if with_tools {
                body["tools"] = Value::Array(
                    defs.iter()
                        .map(|d| json!({"type": "function", "function": {"name": d.name, "description": d.description, "parameters": d.schema}}))
                        .collect(),
                );
            }
            body
        }
    };
    Ok(Request { url, headers, body })
}

fn anthropic_message(item: &Item) -> Option<Value> {
    Some(match item {
        Item::User(text) => json!({"role": "user", "content": text}),
        Item::Assistant { text, calls } if calls.is_empty() => {
            json!({"role": "assistant", "content": text})
        }
        Item::Assistant { text, calls } => {
            let mut parts = Vec::new();
            if !text.trim().is_empty() {
                parts.push(json!({"type": "text", "text": text}));
            }
            for c in calls {
                parts.push(json!({"type": "tool_use", "id": c.id, "name": c.name, "input": if c.input.is_object() { c.input.clone() } else { json!({}) }}));
            }
            json!({"role": "assistant", "content": parts})
        }
        Item::Results(results) => {
            let parts: Vec<Value> = results
                .iter()
                .map(|o| json!({"type": "tool_result", "tool_use_id": o.id, "content": o.content, "is_error": o.is_error}))
                .collect();
            json!({"role": "user", "content": parts})
        }
    })
}

fn openai_messages(item: &Item) -> Vec<Value> {
    match item {
        Item::User(text) => vec![json!({"role": "user", "content": text})],
        Item::Assistant { text, calls } if calls.is_empty() => {
            vec![json!({"role": "assistant", "content": text})]
        }
        Item::Assistant { text, calls } => {
            let list: Vec<Value> = calls
                .iter()
                .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.input.to_string()}}))
                .collect();
            vec![json!({"role": "assistant", "content": text, "tool_calls": list})]
        }
        Item::Results(results) => results
            .iter()
            .map(|o| json!({"role": "tool", "tool_call_id": o.id, "content": o.content}))
            .collect(),
    }
}

fn read_step(provider: Provider, value: &Value, step: usize) -> Result<Step> {
    let mut text = String::new();
    let mut calls = Vec::new();
    match provider {
        Provider::Anthropic => {
            let parts = value
                .get("content")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::Unexpected("the answer had no content".into()))?;
            for p in parts {
                match p.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        text.push_str(p.get("text").and_then(Value::as_str).unwrap_or(""))
                    }
                    Some("tool_use") => calls.push(Call {
                        id: p.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                        name: p
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        input: p.get("input").cloned().unwrap_or(Value::Null),
                    }),
                    _ => {}
                }
            }
        }
        _ => {
            let message = value
                .get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("message"))
                .ok_or_else(|| Error::Unexpected("the answer had no message".into()))?;
            text = message
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            for c in message
                .get("tool_calls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let function = c.get("function");
                let arguments = function
                    .and_then(|f| f.get("arguments"))
                    .map(|a| match a.as_str() {
                        Some(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                        None => a.clone(),
                    })
                    .unwrap_or(Value::Null);
                calls.push(Call {
                    id: c.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                    name: function
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    input: arguments,
                });
            }
        }
    }
    // Some local models leave the call's id empty; the reply to it still needs one.
    for (n, c) in calls.iter_mut().enumerate() {
        if c.id.is_empty() {
            c.id = format!("call_{step}_{n}");
        }
    }
    Ok(Step { text, calls })
}

#[cfg(test)]
mod tests;
