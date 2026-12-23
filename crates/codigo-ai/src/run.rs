// SPDX-License-Identifier: MIT OR Apache-2.0
//! The agent's loop: ask the model, run the tools it calls, hand back what they did, and ask
//! again, until it answers without calling anything.
//!
//! The person is told about everything as it happens (the [`Host`]), and is asked first only for
//! what the [`Policy`] says: with the usual one, the agent reads, edits and runs by itself and
//! stops to ask only before something dangerous.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::agent::{self, Call, Entry, Outcome};
use crate::tools::{self, Done, Policy, Risk, Sandbox};
use crate::{Config, Error, Result};

/// The most model calls in one request from the person, so a loop that never ends still ends.
pub const MAX_STEPS: usize = 60;

/// What the agent tells the person while it works.
#[derive(Clone, Debug)]
pub enum Event {
    /// Words from the model, between tool calls or at the end.
    Say(String),
    /// A tool call is about to run.
    Start(Call),
    /// A tool call ended.
    Done {
        id: String,
        error: bool,
        text: String,
    },
    /// A file on disk was written.
    Changed(PathBuf),
}

/// What a person is asked to allow.
#[derive(Clone, Debug)]
pub struct Approval {
    pub call: Call,
    pub risk: Risk,
}

/// The app side of a run.
pub trait Host {
    fn event(&mut self, event: Event);
    /// Whether the person allows this call. Blocks until they answer.
    fn approve(&mut self, approval: &Approval) -> bool;
    /// The editor's answer to a call: its own tools, and the file tools on a file that is open,
    /// whose text in the editor may be ahead of the disk. `None` leaves the call to the
    /// [`Sandbox`].
    fn editor(&mut self, _call: &Call) -> Option<Done> {
        None
    }
}

/// The output of a tool as the model sees it: never so long that one command fills the request.
const MAX_RESULT: usize = 24_000;

/// Everything a run needs besides the conversation and the host.
pub struct Job<'a> {
    pub config: &'a Config,
    pub key: Option<&'a str>,
    pub system: &'a str,
    pub sandbox: &'a Sandbox,
    pub policy: Policy,
    /// Set to stop the run, and a command that is running.
    pub cancel: &'a AtomicBool,
}

/// Run `entries` (which end with what the person just wrote) to the end. The entries are extended
/// in place with everything that happened, also when the run fails or is stopped.
pub fn run(job: &Job, entries: &mut Vec<Entry>, host: &mut dyn Host) -> Result<()> {
    let Job {
        config,
        key,
        system,
        sandbox,
        policy,
        cancel,
    } = *job;
    for _ in 0..MAX_STEPS {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Setup("stopped".into()));
        }
        let step = agent::step(config, key, system, entries)?;
        if !step.text.trim().is_empty() {
            host.event(Event::Say(step.text.clone()));
        }
        entries.push(Entry::Assistant {
            text: step.text.clone(),
            calls: step.calls.clone(),
        });
        if step.calls.is_empty() {
            return Ok(());
        }
        let mut outcomes = Vec::new();
        for call in &step.calls {
            outcomes.push(one(call, sandbox, policy, cancel, host));
        }
        entries.push(Entry::Results(outcomes));
    }
    Err(Error::Setup(
        "the assistant took too many steps; ask it to continue".into(),
    ))
}

fn one(
    call: &Call,
    sandbox: &Sandbox,
    policy: Policy,
    cancel: &AtomicBool,
    host: &mut dyn Host,
) -> Outcome {
    let id = call.id.clone();
    let finish = |host: &mut dyn Host, error: bool, text: String| {
        let text = crate::prompts::clip(&text, MAX_RESULT).to_owned();
        host.event(Event::Done {
            id: id.clone(),
            error,
            text: text.clone(),
        });
        Outcome {
            id: id.clone(),
            text,
            error,
        }
    };
    host.event(Event::Start(call.clone()));
    if cancel.load(Ordering::Relaxed) {
        return finish(host, true, "stopped by the person".into());
    }
    let risk = tools::risk(call);
    if risk == Risk::Blocked {
        return finish(
            host,
            true,
            "that command is refused: it could destroy the computer's files".into(),
        );
    }
    if policy.asks(risk)
        && !host.approve(&Approval {
            call: call.clone(),
            risk,
        })
    {
        return finish(
            host,
            true,
            "the person did not allow this. Do not retry it; do something else or ask them.".into(),
        );
    }
    let done = host
        .editor(call)
        .unwrap_or_else(|| sandbox.exec(call, cancel));
    if let Some(path) = done.changed {
        host.event(Event::Changed(path));
    }
    finish(host, done.error, done.text)
}

/// The conversation cut to what fits, oldest rounds first. Every kept entry sequence starts with
/// the person's words, so no result is left without the call it answers.
pub fn fit(entries: &mut Vec<Entry>, max_bytes: usize) {
    let mut total: usize = entries.iter().map(Entry::size).sum();
    while total > max_bytes && entries.len() > 1 {
        let drop_to = entries
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, e)| matches!(e, Entry::User(_)))
            .map(|(i, _)| i);
        let Some(i) = drop_to else {
            break;
        };
        let removed: usize = entries.iter().take(i).map(Entry::size).sum();
        entries.drain(..i);
        total -= removed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round(n: usize) -> Vec<Entry> {
        vec![
            Entry::User(format!("q{n}")),
            Entry::Assistant {
                text: "x".repeat(100),
                calls: vec![Call {
                    id: format!("c{n}"),
                    name: "list_files".into(),
                    args: json!({}),
                }],
            },
            Entry::Results(vec![Outcome {
                id: format!("c{n}"),
                text: "y".repeat(100),
                error: false,
            }]),
            Entry::Assistant {
                text: "done".into(),
                calls: Vec::new(),
            },
        ]
    }

    #[test]
    fn fitting_drops_whole_rounds_from_the_front() {
        let mut e: Vec<Entry> = (0..5).flat_map(round).collect();
        fit(&mut e, 700);
        assert!(matches!(e.first(), Some(Entry::User(t)) if t.starts_with('q')));
        assert!(e.len() < 20);
        // The newest round is always kept whole.
        assert!(matches!(e.get(e.len() - 4), Some(Entry::User(t)) if t == "q4"));
    }

    #[test]
    fn a_single_big_round_is_kept() {
        let mut e = round(0);
        fit(&mut e, 10);
        assert_eq!(e.len(), 4);
    }

    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn go(
        cfg: &Config,
        sb: &Sandbox,
        policy: Policy,
        cancelled: bool,
        entries: &mut Vec<Entry>,
        host: &mut Log,
    ) -> Result<()> {
        let cancel = AtomicBool::new(cancelled);
        let job = Job {
            config: cfg,
            key: None,
            system: "sys",
            sandbox: sb,
            policy,
            cancel: &cancel,
        };
        run(&job, entries, host)
    }

    /// A model on this computer that answers each request with the next canned reply.
    fn fake_model(
        replies: Vec<serde_json::Value>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "http://127.0.0.1:{}/v1",
            listener.local_addr().unwrap().port()
        );
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for reply in replies {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let body_at = loop {
                    let n = s.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..body_at]).to_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                while buf.len() < body_at + len {
                    let n = s.read(&mut chunk).unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                seen.push(String::from_utf8_lossy(&buf[body_at..]).into_owned());
                let body = reply.to_string();
                write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (base, handle)
    }

    #[derive(Default)]
    struct Log {
        events: Vec<Event>,
        asked: Vec<String>,
        allow: bool,
        /// What the editor answers to `editor_state`.
        state: Option<String>,
    }

    impl Host for Log {
        fn event(&mut self, event: Event) {
            self.events.push(event);
        }
        fn approve(&mut self, a: &Approval) -> bool {
            self.asked.push(a.call.name.clone());
            self.allow
        }
        fn editor(&mut self, call: &Call) -> Option<Done> {
            (call.name == "editor_state")
                .then(|| self.state.clone().map(Done::ok))
                .flatten()
        }
    }

    fn tool_reply(id: &str, name: &str, args: serde_json::Value) -> serde_json::Value {
        json!({ "choices": [{ "message": { "content": "working", "tool_calls": [
            { "id": id, "type": "function",
              "function": { "name": name, "arguments": args.to_string() } }
        ]}}]})
    }

    fn setup(
        replies: Vec<serde_json::Value>,
    ) -> (
        tempfile::TempDir,
        Sandbox,
        Config,
        std::thread::JoinHandle<Vec<String>>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sb = Sandbox::new(dir.path()).unwrap();
        let (base, server) = fake_model(replies);
        let cfg = Config {
            provider: crate::Provider::Custom,
            model: "test".into(),
            base_url: base,
        };
        (dir, sb, cfg, server)
    }

    #[test]
    fn the_agent_edits_a_file_by_itself_and_then_answers() {
        let (dir, sb, cfg, server) = setup(vec![
            tool_reply(
                "a",
                "write_file",
                json!({ "path": "hello.txt", "content": "hi\n" }),
            ),
            json!({ "choices": [{ "message": { "content": "Hecho: creé **hello.txt**." } }] }),
        ]);
        let mut entries = vec![Entry::User("create hello.txt".into())];
        let mut host = Log::default();
        go(&cfg, &sb, Policy::Balanced, false, &mut entries, &mut host).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "hi\n"
        );
        assert!(host.asked.is_empty(), "an edit needs no yes by default");
        assert!(host.events.iter().any(|e| matches!(e, Event::Changed(_))));
        assert!(matches!(entries.last(), Some(Entry::Assistant { calls, .. }) if calls.is_empty()));
        let seen = server.join().unwrap();
        let second: serde_json::Value = serde_json::from_str(&seen[1]).unwrap();
        let sent = second["messages"].as_array().unwrap();
        assert_eq!(
            sent.last().unwrap()["tool_call_id"],
            "a",
            "the result goes back"
        );
    }

    #[test]
    fn a_dangerous_command_waits_for_the_person_and_a_no_is_final() {
        let (dir, sb, cfg, server) = setup(vec![
            tool_reply("a", "run_command", json!({ "command": "rm -rf build" })),
            json!({ "choices": [{ "message": { "content": "ok, no lo hago" } }] }),
        ]);
        std::fs::create_dir(dir.path().join("build")).unwrap();
        let mut entries = vec![Entry::User("clean".into())];
        let mut host = Log::default();
        go(&cfg, &sb, Policy::Balanced, false, &mut entries, &mut host).unwrap();
        assert_eq!(host.asked, ["run_command"]);
        assert!(dir.path().join("build").exists(), "it did not run");
        let seen = server.join().unwrap();
        assert!(seen[1].contains("did not allow"));
    }

    #[test]
    fn careful_asks_for_edits_and_free_never_asks() {
        for (policy, asks) in [(Policy::Careful, 1), (Policy::Free, 0)] {
            let (_d, sb, cfg, server) = setup(vec![
                tool_reply("a", "write_file", json!({ "path": "x", "content": "1" })),
                json!({ "choices": [{ "message": { "content": "done" } }] }),
            ]);
            let mut entries = vec![Entry::User("go".into())];
            let mut host = Log {
                allow: true,
                ..Log::default()
            };
            go(&cfg, &sb, policy, false, &mut entries, &mut host).unwrap();
            assert_eq!(host.asked.len(), asks, "{policy:?}");
            server.join().unwrap();
        }
    }

    #[test]
    fn the_editor_answers_its_own_tools_and_the_project_the_rest() {
        let (dir, sb, cfg, server) = setup(vec![
            tool_reply("a", "editor_state", json!({})),
            tool_reply("b", "read_file", json!({ "path": "a.txt" })),
            json!({ "choices": [{ "message": { "content": "done" } }] }),
        ]);
        std::fs::write(dir.path().join("a.txt"), "from disk\n").unwrap();
        let mut entries = vec![Entry::User("look".into())];
        let mut host = Log {
            state: Some("main.rs is open".into()),
            ..Log::default()
        };
        go(&cfg, &sb, Policy::Careful, false, &mut entries, &mut host).unwrap();
        assert!(host.asked.is_empty(), "looking never asks");
        let seen = server.join().unwrap();
        assert!(seen[0].contains("rename_symbol"), "its tools are offered");
        assert!(seen[1].contains("main.rs is open"));
        assert!(seen[2].contains("from disk"));
    }

    #[test]
    fn stopping_ends_the_run() {
        let (_d, sb, cfg, _server) = setup(vec![]);
        let mut entries = vec![Entry::User("go".into())];
        let mut host = Log::default();
        let r = go(&cfg, &sb, Policy::Free, true, &mut entries, &mut host);
        assert!(r.is_err());
    }
}
