use super::*;
use crate::desk::tests::window;

/// A window whose door keeps its settings in a folder of the test.
fn open(files: &[(&str, &str)], policy: &str) -> (tempfile::TempDir, tempfile::TempDir, App) {
    let (dir, mut app) = window(files);
    let own = tempfile::tempdir().unwrap();
    app.door = Door::with(Store::in_dir(Some(own.path().to_path_buf()), Some(APP)));
    app.settings.ai_agent = true;
    app.settings.ai_policy = policy.into();
    (dir, own, app)
}

/// Call a tool the way the MCP server does: look each frame until it is ready, then take it.
fn ask(app: &mut App, tool: &str, input: &Value) -> Result<Value, String> {
    let until = Instant::now() + Duration::from_secs(20);
    while !(Desk { app }).ready(tool, input) {
        assert!(Instant::now() < until, "{tool} never ends");
        std::thread::sleep(Duration::from_millis(5));
    }
    Desk { app }.call(tool, input)
}

fn rows(app: &App) -> Vec<(String, bool)> {
    let steps = app.ai.turns.iter().filter_map(|t| t.tool.as_ref());
    steps
        .map(|r| {
            let ended = matches!(r.state, crate::ai_ui::Ran::Done(_));
            (r.call.name.clone(), ended)
        })
        .collect()
}

#[test]
fn nobody_comes_in_until_the_person_says_so() {
    let (_dir, own, mut app) = open(&[], "free");
    assert!(!app.door.agents);
    poll(&mut app);
    assert!(app.door.live.is_none());
    app.door.agents = true;
    app.door.save().unwrap();
    let kept = Door::with(Store::in_dir(Some(own.path().to_path_buf()), Some(APP)));
    assert!(kept.agents);
}

#[test]
fn an_agent_reads_and_edits_and_the_person_sees_each_step() {
    let (dir, _own, mut app) = open(&[("a.txt", "one\n")], "free");
    let read = ask(&mut app, "read_file", &json!({"path": "a.txt"})).unwrap();
    assert!(read.to_string().contains("one"));
    let edit = json!({"path": "a.txt", "old_text": "one", "new_text": "two"});
    ask(&mut app, "edit_file", &edit).unwrap();
    let path = dir.path().join("a.txt");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "two\n");
    assert_eq!(
        rows(&app),
        [("read_file".into(), true), ("edit_file".into(), true)]
    );
    assert!(!app.door.working() && app.door.jobs.is_empty());
}

#[test]
fn a_step_the_person_wants_to_see_first_waits_for_a_yes() {
    let (dir, _own, mut app) = open(&[("a.txt", "one\n")], "careful");
    let path = dir.path().join("a.txt");
    let edit = json!({"path": "a.txt", "content": "two\n"});
    assert!(!(Desk { app: &mut app }).ready("write_file", &edit));
    assert!(app.assistant_open, "the question is in sight");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");
    app.door.asking.take().unwrap().answer(false);
    assert!(ask(&mut app, "write_file", &edit).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");

    assert!(!(Desk { app: &mut app }).ready("write_file", &edit));
    app.door.asking.take().unwrap().answer(true);
    ask(&mut app, "write_file", &edit).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "two\n");
}

#[test]
fn an_assistant_that_may_not_work_alone_makes_agents_ask() {
    let (_dir, _own, mut app) = open(&[], "free");
    app.settings.ai_agent = false;
    let write = json!({"path": "new.txt", "content": "x"});
    assert!(!(Desk { app: &mut app }).ready("write_file", &write));
    assert!(app.door.asking.is_some());
}

#[test]
fn stop_ends_what_runs_and_refuses_what_is_asked() {
    let (_dir, _own, mut app) = open(&[], "careful");
    let write = json!({"path": "new.txt", "content": "x"});
    assert!(!(Desk { app: &mut app }).ready("write_file", &write));
    stop(&mut app);
    assert!(ask(&mut app, "write_file", &write).is_err());
    assert!(!app.door.working());

    app.settings.ai_policy = "free".into();
    let sleep = json!({"command": "sleep 30"});
    let since = Instant::now();
    assert!(!(Desk { app: &mut app }).ready("run_command", &sleep));
    stop(&mut app);
    let _ = ask(&mut app, "run_command", &sleep);
    assert!(since.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_long_call_says_so_and_the_same_call_brings_the_result() {
    let (_dir, _own, mut app) = open(&[], "free");
    let run = json!({"command": "sleep 1 && echo finished"});
    assert!(!(Desk { app: &mut app }).ready("run_command", &run));
    app.door.jobs[0].since -= SAY_SOMETHING + Duration::from_secs(1);
    let said = ask(&mut app, "run_command", &run).unwrap();
    assert!(said.to_string().contains("still running"), "{said}");
    let said = ask(&mut app, "run_command", &run).unwrap();
    assert!(said.to_string().contains("finished"), "{said}");
    assert_eq!(rows(&app).len(), 1, "it ran once");
}

#[test]
fn nothing_outside_the_project_and_nothing_without_one() {
    let (_dir, _own, mut app) = open(&[], "free");
    assert!(ask(&mut app, "read_file", &json!({"path": "../outside.txt"})).is_err());
    assert!(ask(&mut app, "no_such_tool", &json!({})).is_err());
    app.close_project();
    let said = ask(&mut app, "write_file", &json!({"path": "a", "content": ""})).unwrap_err();
    assert!(said.contains("No folder is open"), "{said}");
    let state = Desk { app: &mut app }.context().unwrap();
    assert!(state["project"].is_null());
}

#[test]
fn the_tools_say_which_only_look() {
    let (_dir, _own, mut app) = open(&[], "free");
    let tools = Desk { app: &mut app }.tools();
    let looks = |name: &str| tools.iter().find(|t| t.name == name).unwrap().read_only;
    assert!(looks("read_file") && looks("problems") && looks("look_up"));
    for name in ["edit_file", "write_file", "run_command", "rename_symbol"] {
        assert!(!looks(name), "{name}");
    }
}
