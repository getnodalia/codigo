use super::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;

struct Script {
    answers: RefCell<VecDeque<Result<Value>>>,
    seen: RefCell<Vec<Value>>,
}

impl Script {
    fn new(answers: Vec<Result<Value>>) -> Script {
        Script {
            answers: RefCell::new(answers.into()),
            seen: RefCell::new(Vec::new()),
        }
    }
}

impl Transport for Script {
    fn send(&self, request: &Request) -> Result<Value> {
        self.seen.borrow_mut().push(request.body.clone());
        self.answers
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Err(Error::Unexpected("the script ran out".into())))
    }
}

#[derive(Default)]
struct Window {
    events: RefCell<Vec<Event>>,
    asked: RefCell<Vec<Ask>>,
    allow: Cell<bool>,
}

impl Host for Window {
    fn event(&self, event: Event) {
        self.events.borrow_mut().push(event);
    }
    fn approve(&self, ask: &Ask) -> bool {
        self.asked.borrow_mut().push(ask.clone());
        self.allow.get()
    }
    fn stopped(&self) -> bool {
        false
    }
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().expect("dir");
    fs::write(d.path().join("a.txt"), "one\ntwo\n").expect("a");
    let root = d.path().canonicalize().expect("root");
    (d, root)
}

fn job<'a>(
    cfg: &'a Config,
    msgs: &'a [Message],
    root: &std::path::Path,
    approval: Approval,
) -> Job<'a> {
    Job {
        config: cfg,
        key: Some("sk-test-key"),
        system: "sys",
        plain_system: "plain",
        messages: msgs,
        root: Some(root.to_path_buf()),
        unsaved: HashMap::new(),
        approval,
    }
}

fn anthropic_calls(text: &str, calls: &[(&str, &str, Value)]) -> Value {
    let mut parts = vec![json!({"type": "text", "text": text})];
    for (id, name, input) in calls {
        parts.push(json!({"type": "tool_use", "id": id, "name": name, "input": input}));
    }
    json!({ "content": parts })
}

fn openai_calls(text: &str, calls: &[(&str, &str, Value)]) -> Value {
    let list: Vec<Value> = calls
        .iter()
        .map(|(id, name, input)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": input.to_string()}}))
        .collect();
    json!({"choices": [{"message": {"content": text, "tool_calls": list}}]})
}

#[test]
fn the_agent_edits_a_file_and_runs_a_command_without_asking() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::Anthropic);
    let msgs = [Message::user("rename one to uno and show the file")];
    let script = Script::new(vec![
        Ok(anthropic_calls(
            "On it.",
            &[(
                "t1",
                "edit_file",
                json!({"path": "a.txt", "old_text": "one", "new_text": "uno"}),
            )],
        )),
        Ok(anthropic_calls(
            "",
            &[("t2", "run_command", json!({"command": "cat a.txt"}))],
        )),
        Ok(anthropic_calls("Done: one is now uno.", &[])),
    ]);
    let window = Window::default();
    let end = run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window).expect("run");
    assert_eq!(end, Finish::Done);
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).expect("read"),
        "uno\ntwo\n"
    );
    assert!(
        window.asked.borrow().is_empty(),
        "an ordinary edit and command ask nothing"
    );
    let events = window.events.borrow();
    assert_eq!(events.first(), Some(&Event::Say("On it.".into())));
    assert_eq!(
        events.last(),
        Some(&Event::Say("Done: one is now uno.".into()))
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Finish { id, ok: true, diff: Some(_), .. } if id == "t1")));
    // The second request carries the first call and its result, in Anthropic's shape.
    let seen = script.seen.borrow();
    let second = &seen[1]["messages"];
    assert_eq!(second[1]["content"][1]["type"], "tool_use");
    assert_eq!(second[2]["content"][0]["type"], "tool_result");
    assert_eq!(second[2]["content"][0]["tool_use_id"], "t1");
    assert!(seen[0]["tools"].as_array().is_some_and(|t| t.len() == 6));
    assert!(!seen[0].to_string().contains("sk-test-key"));
}

#[test]
fn openai_style_calls_and_results_use_the_tool_role() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::OpenAi);
    let msgs = [Message::user("read a.txt")];
    let script = Script::new(vec![
        Ok(openai_calls(
            "",
            &[("c1", "read_file", json!({"path": "a.txt"}))],
        )),
        Ok(json!({"choices": [{"message": {"content": "It has two lines."}}]})),
    ]);
    let window = Window::default();
    run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window).expect("run");
    let seen = script.seen.borrow();
    let m = &seen[1]["messages"];
    assert_eq!(m[0]["role"], "system");
    assert_eq!(m[2]["tool_calls"][0]["function"]["name"], "read_file");
    assert_eq!(m[3]["role"], "tool");
    assert_eq!(m[3]["tool_call_id"], "c1");
    assert!(m[3]["content"].as_str().is_some_and(|c| c.contains("two")));
}

#[test]
fn dangerous_commands_ask_and_a_no_is_passed_on_to_the_model() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::Anthropic);
    let msgs = [Message::user("clean up")];
    let script = Script::new(vec![
        Ok(anthropic_calls(
            "",
            &[("t1", "run_command", json!({"command": "rm -rf a.txt"}))],
        )),
        Ok(anthropic_calls("I left it alone.", &[])),
    ]);
    let window = Window::default();
    run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window).expect("run");
    assert!(root.join("a.txt").exists());
    let asked = window.asked.borrow();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].reason, Some("It deletes files."));
    let seen = script.seen.borrow();
    let result = seen[1]["messages"][2]["content"][0]["content"]
        .as_str()
        .unwrap_or("");
    assert!(
        result.contains("did not allow")
            && seen[1]["messages"][2]["content"][0]["is_error"] == true
    );

    // And when the person allows it, it runs.
    let script = Script::new(vec![
        Ok(anthropic_calls(
            "",
            &[("t1", "run_command", json!({"command": "rm a.txt"}))],
        )),
        Ok(anthropic_calls("Removed.", &[])),
    ]);
    let window = Window::default();
    window.allow.set(true);
    run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window).expect("run");
    #[cfg(unix)]
    assert!(!root.join("a.txt").exists());
}

#[test]
fn the_ask_levels_decide_what_asks() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::Anthropic);
    let msgs = [Message::user("go")];
    let calls = [
        (
            "t1",
            "edit_file",
            json!({"path": "a.txt", "old_text": "one", "new_text": "1"}),
        ),
        ("t2", "run_command", json!({"command": "echo hi"})),
        ("t3", "read_file", json!({"path": "a.txt"})),
    ];
    for (approval, asked) in [
        (Approval::Auto, 0),
        (Approval::Commands, 1),
        (Approval::Everything, 2),
    ] {
        let script = Script::new(vec![
            Ok(anthropic_calls("", &calls)),
            Ok(anthropic_calls("ok", &[])),
        ]);
        let window = Window::default();
        window.allow.set(true);
        run_with(&script, &job(&cfg, &msgs, &root, approval), &window).expect("run");
        assert_eq!(window.asked.borrow().len(), asked, "{approval:?}");
        // Put the file back for the next level.
        fs::write(root.join("a.txt"), "one\ntwo\n").expect("reset");
    }
}

#[test]
fn a_provider_that_cannot_call_tools_is_asked_the_plain_way() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::Ollama);
    let msgs = [Message::user("hello")];
    let script = Script::new(vec![
        Err(Error::Api(
            "registry.ollama.ai/library/x does not support tools".into(),
        )),
        Ok(json!({"choices": [{"message": {"content": "Hi!"}}]})),
    ]);
    let window = Window::default();
    let end = run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window).expect("run");
    assert_eq!(end, Finish::Done);
    let seen = script.seen.borrow();
    assert!(seen[0].get("tools").is_some() && seen[1].get("tools").is_none());
    assert_eq!(
        window.events.borrow().as_slice(),
        [Event::NoTools, Event::Say("Hi!".into())]
    );
    assert_eq!(seen[0]["messages"][0]["content"], "sys");
    assert_eq!(seen[1]["messages"][0]["content"], "plain");
}

#[test]
fn a_model_that_never_stops_is_stopped_for_it() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::Anthropic);
    let msgs = [Message::user("loop")];
    let answers = (0..MAX_STEPS + 5)
        .map(|n| {
            Ok(anthropic_calls(
                "",
                &[(&format!("t{n}"), "list_files", json!({}))],
            ))
        })
        .collect();
    let script = Script::new(answers);
    let window = Window::default();
    let end = run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window).expect("run");
    assert_eq!(end, Finish::OutOfSteps);
    assert_eq!(script.seen.borrow().len(), MAX_STEPS);
}

#[test]
fn errors_from_the_provider_end_the_run() {
    let (_d, root) = project();
    let cfg = Config::new(Provider::Anthropic);
    let msgs = [Message::user("x")];
    let script = Script::new(vec![Err(Error::RateLimited)]);
    let window = Window::default();
    assert_eq!(
        run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window),
        Err(Error::RateLimited)
    );
    let script = Script::new(vec![Ok(json!({"content": []}))]);
    assert!(matches!(
        run_with(&script, &job(&cfg, &msgs, &root, Approval::Auto), &window),
        Err(Error::Unexpected(_))
    ));
}

#[test]
fn old_tool_results_are_shortened_when_the_conversation_grows() {
    let big = "x".repeat(TRIM_AT);
    let mut items = vec![
        Item::User("go".into()),
        Item::Results(vec![Outcome {
            id: "a".into(),
            content: big,
            is_error: false,
        }]),
        Item::Results(vec![Outcome {
            id: "b".into(),
            content: "y".repeat(400),
            is_error: false,
        }]),
    ];
    shorten_old_results(&mut items);
    let Item::Results(first) = &items[1] else {
        return;
    };
    assert!(first[0].content.starts_with("[an earlier result"));
}

#[test]
fn malformed_answers_never_panic() {
    for provider in Provider::ALL {
        for v in [
            Value::Null,
            json!({}),
            json!({"content": "x", "choices": 3}),
            json!({"content": [{"type": "tool_use"}], "choices": [{"message": {"tool_calls": [{"function": {"arguments": "{"}}]}}]}),
            json!({"choices": [{"message": {"tool_calls": [5, null]}}]}),
        ] {
            let _ = read_step(provider, &v, 0);
        }
    }
}

#[test]
fn approval_levels_round_trip_and_default_to_working_on_its_own() {
    for a in Approval::ALL {
        assert_eq!(Approval::from_id(a.id()), a);
    }
    assert_eq!(Approval::from_id("nonsense"), Approval::Auto);
}

#[test]
fn without_a_folder_the_assistant_only_talks() {
    let cfg = Config::new(Provider::Anthropic);
    let msgs = [Message::user("what is a monad?")];
    let script = Script::new(vec![Ok(anthropic_calls(
        "A monoid in the category of endofunctors.",
        &[],
    ))]);
    let window = Window::default();
    let mut j = job(&cfg, &msgs, std::path::Path::new(""), Approval::Auto);
    j.root = None;
    run_with(&script, &j, &window).expect("run");
    let seen = script.seen.borrow();
    assert!(seen[0].get("tools").is_none());
    assert_eq!(seen[0]["system"], "plain");
}
