use super::*;
use serde_json::json;

/// A window with `files` as its project, nothing open and nothing of the person's settings.
pub(crate) fn window(files: &[(&str, &str)]) -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let none: [std::ffi::OsString; 0] = [];
    let opener = match nodalia_open::Config::new("dev.danielmiguelt.Codigo.test")
        .hand_over(false)
        .start(none)
    {
        nodalia_open::Launch::Run(opener) => opener,
        nodalia_open::Launch::Forwarded => panic!("a test never hands over"),
    };
    let settings = codigo_engine::Settings {
        check_updates: false,
        language_servers: false,
        ..codigo_engine::Settings::default()
    };
    let mut app = App::new(&egui::Context::default(), settings, &[], opener);
    app.tabs.clear();
    app.opening.clear();
    app.closed.clear();
    app.active = 0;
    app.open_project(dir.path().to_path_buf(), false);
    (dir, app)
}

fn call(name: &str, args: Value) -> Call {
    Call {
        id: "1".into(),
        name: name.into(),
        args,
    }
}

fn sandbox(app: &App) -> Sandbox {
    Sandbox::new(&app.project.as_ref().unwrap().root).unwrap()
}

/// The answer to a call the editor gives at once.
fn now(app: &mut App, name: &str, args: Value) -> Done {
    let sandbox = sandbox(app);
    match begin(app, &sandbox, &call(name, args)) {
        Begin::Done(done) => done,
        Begin::Wait(_) => panic!("{name} waits"),
        Begin::Files => panic!("{name} is left to the files"),
    }
}

fn for_the_files(app: &mut App, name: &str, args: Value) -> bool {
    let sandbox = sandbox(app);
    matches!(begin(app, &sandbox, &call(name, args)), Begin::Files)
}

fn typed(app: &mut App, text: &str) {
    let tab = app.tabs.get_mut(app.active).unwrap();
    tab.doc.apply(|b| b.replace_all_text(text));
}

fn on_screen(app: &App) -> String {
    app.active_doc().unwrap().buffer().text()
}

#[test]
fn a_file_nobody_has_open_is_left_to_the_disk() {
    let (_dir, mut app) = window(&[("a.txt", "one\n")]);
    let path = json!({"path": "a.txt"});
    assert!(for_the_files(&mut app, "read_file", path));
    let edit = json!({"path": "a.txt", "old_text": "one", "new_text": "two"});
    assert!(for_the_files(&mut app, "edit_file", edit));
    let run = json!({"command": "ls"});
    assert!(for_the_files(&mut app, "run_command", run));
    assert!(app.tabs.is_empty());
}

#[test]
fn unsaved_text_is_read_and_edited_where_the_person_has_it() {
    let (dir, mut app) = window(&[("a.txt", "one\n")]);
    let path = dir.path().join("a.txt");
    app.open_path(&path, None, false);
    typed(&mut app, "one\nñandú typed\n");
    let read = now(&mut app, "read_file", json!({"path": "a.txt"}));
    assert!(read.text.contains("ñandú typed"), "{}", read.text);

    let edit = json!({"path": "a.txt", "old_text": "typed", "new_text": "changed"});
    let done = now(&mut app, "edit_file", edit);
    assert!(!done.error, "{}", done.text);
    assert!(done.text.contains("not on disk"), "{}", done.text);
    assert_eq!(on_screen(&app), "one\nñandú changed\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");

    let done = now(&mut app, "save_file", json!({"path": "a.txt"}));
    assert!(!done.error);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "one\nñandú changed\n"
    );
}

#[test]
fn an_edit_to_a_clean_open_file_is_saved_and_can_be_undone() {
    let (dir, mut app) = window(&[("a.txt", "one  \ntwo\n")]);
    let path = dir.path().join("a.txt");
    app.open_path(&path, None, false);
    let edit = json!({"path": "a.txt", "old_text": "two", "new_text": "three"});
    let done = now(&mut app, "edit_file", edit);
    assert!(!done.error, "{}", done.text);
    // Only what was asked: the spaces on the other line stay.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one  \nthree\n");
    app.tabs[0].doc.apply(codigo_text::Buffer::undo);
    assert_eq!(on_screen(&app), "one  \ntwo\n");
}

#[test]
fn a_file_that_changed_in_both_places_is_not_touched() {
    let (dir, mut app) = window(&[("a.txt", "one\n")]);
    app.open_path(&dir.path().join("a.txt"), None, false);
    typed(&mut app, "mine\n");
    app.tabs[0].doc.conflict = true;
    let write = json!({"path": "a.txt", "content": "theirs\n"});
    assert!(now(&mut app, "write_file", write).error);
    assert_eq!(on_screen(&app), "mine\n");
}

#[test]
fn showing_a_place_selects_it_and_stays_in_the_project() {
    let (_dir, mut app) = window(&[("src/a.rs", "fn a() {\n    b();\n}\n")]);
    app.focus_editor = false;
    let place = json!({"path": "src/a.rs", "line": 1, "end_line": 900});
    let done = now(&mut app, "open_file", place);
    assert!(!done.error, "{}", done.text);
    assert!(!app.focus_editor, "the keyboard stays where it was");
    let state = state(&app);
    assert_eq!(state["editing"]["path"], "src/a.rs");
    assert_eq!(state["editing"]["selected"]["from_line"], 1);
    assert!(now(&mut app, "open_file", json!({"path": "../x"})).error);
    assert!(now(&mut app, "open_file", json!({"path": "nope.rs"})).error);
}

#[test]
fn the_state_never_tells_what_is_in_a_file_outside_the_project() {
    let (_dir, mut app) = window(&[("a.txt", "one\n")]);
    let other = tempfile::tempdir().unwrap();
    let path = other.path().join("private.txt");
    std::fs::write(&path, "secret words").unwrap();
    app.open_path(&path, None, false);
    let state = state(&app);
    assert!(state.get("editing").is_none());
    assert!(!state.to_string().contains("secret words"));
}

#[test]
fn a_file_is_borrowed_without_moving_the_person() {
    let (dir, mut app) = window(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
    app.open_path(&dir.path().join("a.txt"), None, false);
    let there = app.active_doc().unwrap().id();
    let b = dir.path().join("b.txt").canonicalize().unwrap();
    let opened = borrow(&mut app, &b).unwrap();
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.active_doc().unwrap().id(), there);
    give_back(&mut app, &opened);
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.active_doc().unwrap().id(), there);
    assert!(app.closed.is_empty(), "Reopen closed file ignores it");
}

#[test]
fn edits_from_a_server_reach_every_file_and_unsaved_work_stays_unsaved() {
    let (dir, mut app) = window(&[("a.txt", "old a\n"), ("b.txt", "old b\n")]);
    let a = dir.path().join("a.txt").canonicalize().unwrap();
    let b = dir.path().join("b.txt").canonicalize().unwrap();
    app.open_path(&a, None, false);
    typed(&mut app, "old a, typing\n");
    let opened = borrow(&mut app, &b).unwrap();
    let mut work = Work {
        what: What::Change(vec![renamed(&a), renamed(&b)]),
        sandbox: sandbox(&app),
        since: Instant::now(),
        opened,
    };
    let done = step(&mut app, &mut work).unwrap();
    assert!(done.text.contains("a.txt (not saved"), "{}", done.text);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "old a\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "new b\n");
    assert_eq!(on_screen(&app), "new a, typing\n");
    assert_eq!(app.tabs.len(), 1);
}

#[test]
fn without_a_server_the_agent_is_told_what_to_use_instead() {
    let (_dir, mut app) = window(&[("a.rs", "fn a() {}\n")]);
    let said = now(&mut app, "problems", json!({}));
    assert!(said.text.contains("turned off"));
    let sandbox = sandbox(&app);
    let args = json!({"path": "a.rs", "what": "references", "line": 1, "name": "a"});
    let Begin::Wait(mut work) = begin(&mut app, &sandbox, &call("look_up", args)) else {
        panic!("it asks the server");
    };
    let done = step(&mut app, &mut work).unwrap();
    assert!(done.error && done.text.contains("turned off"));
    assert!(app.tabs.is_empty(), "what it opened is closed");
    let args = json!({"path": "a.rs", "what": "references", "line": 1, "name": "zzz"});
    let said = now(&mut app, "look_up", args);
    assert!(said.text.contains("not on line 1"));
    assert!(app.tabs.is_empty());
}

#[test]
fn every_step_has_an_icon() {
    for tool in codigo_ai::tools::all_specs() {
        let icon = crate::ai_ui::tool_icon(&call(tool.name, json!({})));
        assert!(nodalia_theme::icons::get(icon).is_some(), "{icon}");
    }
}

#[test]
fn a_name_is_found_as_a_word_before_as_a_part() {
    assert_eq!(whole_word("ñañ = total_a + a", "a"), Some(16));
    assert_eq!(whole_word("catalog", "log"), Some(4));
    assert_eq!(whole_word("nothing", "x"), None);
}

#[test]
fn the_analysis_answers_and_fills_the_panel() {
    let (_dir, mut app) = window(&[("a.py", "x = 1\neval(x)\n")]);
    let sandbox = sandbox(&app);
    let Begin::Wait(mut work) = begin(&mut app, &sandbox, &call("quality", json!({}))) else {
        panic!("it runs apart");
    };
    let until = Instant::now() + Duration::from_secs(20);
    let done = loop {
        if let Some(done) = step(&mut app, &mut work) {
            break done;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(done.text.contains("a.py:2"), "{}", done.text);
    assert!(app.quality.report.is_some());
}

/// A server's edit that writes "new" over the first three characters.
fn renamed(path: &Path) -> FileChange {
    FileChange {
        path: path.to_path_buf(),
        edits: vec![codigo_engine::PlaceEdit {
            start: (0, 0),
            end: (0, 3),
            new_text: "new".into(),
        }],
    }
}
