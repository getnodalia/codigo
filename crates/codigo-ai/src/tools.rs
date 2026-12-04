// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the agent can do in a project: look, search, change files and run commands.
//!
//! Everything stays inside the project folder (paths are checked, symlinks included), nothing is
//! read or written bigger than a cap, and every result is text for the model plus a short line
//! for the person. The tools run on the agent's own thread, never on the interface's.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use codigo_text::search::Query;
use codigo_workspace::search::{search, SearchOptions};
use serde_json::{json, Value};

use crate::edits::{self, Locate};
use crate::prompts::clip;

/// The most text of a file returned in one read.
const MAX_READ_CHARS: usize = 60_000;
/// Files bigger than this are not read or rewritten.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// The most text one write may carry.
const MAX_WRITE_BYTES: usize = 1024 * 1024;
const MAX_LISTED: usize = 500;
const MAX_HITS: usize = 100;
/// What a command's output is cut to before the model sees it.
const OUTPUT_HEAD: usize = 6_000;
const OUTPUT_TAIL: usize = 14_000;
const DEFAULT_TIMEOUT: u64 = 120;
const MAX_TIMEOUT: u64 = 900;
/// How much output is kept from a command that never stops talking.
const MAX_CAPTURE: usize = 4 * 1024 * 1024;

/// What a tool does, for how it is shown and when it asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Read,
    List,
    Search,
    Edit,
    Write,
    Run,
    Unknown,
}

/// One tool the model may call.
pub struct Def {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

pub fn definitions() -> Vec<Def> {
    vec![
        Def {
            name: "read_file",
            description: "Read a text file of the project. Paths are relative to the project folder. Use offset and limit (in lines) for a part of a big file.",
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the project folder."},
                    "offset": {"type": "integer", "description": "First line to read, starting at 1."},
                    "limit": {"type": "integer", "description": "How many lines to read (default 2000)."}
                },
                "required": ["path"]
            }),
        },
        Def {
            name: "list_files",
            description: "List the files under a folder of the project (ignored files such as target/ and node_modules/ are left out). Without a path, the whole project.",
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Folder, relative to the project folder. Default: the project folder."}
                }
            }),
        },
        Def {
            name: "search",
            description: "Search the text of the project's files. Returns path:line: text for each match.",
            schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "The text to find."},
                    "regex": {"type": "boolean", "description": "Treat the pattern as a regular expression."},
                    "case_sensitive": {"type": "boolean", "description": "Match upper and lower case exactly (default false)."},
                    "path": {"type": "string", "description": "Only search under this folder."}
                },
                "required": ["pattern"]
            }),
        },
        Def {
            name: "edit_file",
            description: "Change an existing file by replacing text. old_text must appear in the file exactly once, so include enough surrounding lines; copy it exactly as it is in the file. Make several small edits rather than one huge one.",
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the project folder."},
                    "old_text": {"type": "string", "description": "The lines to replace, exactly as in the file."},
                    "new_text": {"type": "string", "description": "What to put there instead."}
                },
                "required": ["path", "old_text", "new_text"]
            }),
        },
        Def {
            name: "write_file",
            description: "Create a file, or replace a whole file, with the given content. Folders are created as needed. Prefer edit_file for a change to an existing file.",
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the project folder."},
                    "content": {"type": "string", "description": "The whole content of the file."}
                },
                "required": ["path", "content"]
            }),
        },
        Def {
            name: "run_command",
            description: "Run a shell command in the project folder and return its output and exit code. Use it to build, run tests, run the formatter or look around with git. It cannot ask for input.",
            schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "The command line."},
                    "timeout_seconds": {"type": "integer", "description": "Stop it after this long (default 120, at most 900)."}
                },
                "required": ["command"]
            }),
        },
    ]
}

pub fn kind(name: &str) -> Kind {
    match name {
        "read_file" => Kind::Read,
        "list_files" => Kind::List,
        "search" => Kind::Search,
        "edit_file" => Kind::Edit,
        "write_file" => Kind::Write,
        "run_command" => Kind::Run,
        _ => Kind::Unknown,
    }
}

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn number(input: &Value, key: &str) -> Option<u64> {
    input.get(key).and_then(Value::as_u64)
}

/// A line naming what a call works on, for the person to read.
pub fn title(name: &str, input: &Value) -> String {
    match kind(name) {
        Kind::Run => clip(text(input, "command").unwrap_or(""), 300).to_owned(),
        Kind::Search => text(input, "pattern").unwrap_or("").to_owned(),
        Kind::List => text(input, "path")
            .filter(|p| !p.is_empty())
            .unwrap_or(".")
            .to_owned(),
        Kind::Unknown => name.to_owned(),
        _ => text(input, "path").unwrap_or("").to_owned(),
    }
}

/// The folder and the unsaved text of the editor that the tools work against.
pub struct Workspace {
    pub root: PathBuf,
    /// Open files with changes not saved yet: path → the text in the editor. The agent reads that
    /// text, and does not write over it.
    pub unsaved: HashMap<PathBuf, String>,
}

/// What a finished tool call reports.
pub struct Done {
    pub ok: bool,
    /// What the model reads.
    pub content: String,
    /// One line for the person.
    pub summary: String,
    /// Lines removed and added, for edits and writes.
    pub diff: Option<(Vec<String>, Vec<String>)>,
}

impl Done {
    fn ok(content: String, summary: impl Into<String>) -> Done {
        Done {
            ok: true,
            content,
            summary: summary.into(),
            diff: None,
        }
    }

    pub fn fail(message: impl Into<String>) -> Done {
        let message = message.into();
        Done {
            ok: false,
            summary: message.clone(),
            content: message,
            diff: None,
        }
    }
}

/// Run one call. Nothing here panics: a bad argument is an error for the model to read.
pub fn execute(ws: &Workspace, name: &str, input: &Value, stop: &dyn Fn() -> bool) -> Done {
    let result = match name {
        "read_file" => read_file(ws, input),
        "list_files" => list_files(ws, input),
        "search" => search_files(ws, input),
        "edit_file" => edit_file(ws, input),
        "write_file" => write_file(ws, input),
        "run_command" => run_command(ws, input, stop),
        other => Err(format!("there is no tool called {other}")),
    };
    result.unwrap_or_else(Done::fail)
}

/// `path` as a place inside the project: relative, no `..`, and no symlink out of the folder.
fn resolve(ws: &Workspace, path: &str) -> Result<PathBuf, String> {
    let given = path.trim();
    let rel = if given.is_empty() || given == "." {
        String::new()
    } else if let Some(inside) = Path::new(given)
        .strip_prefix(&ws.root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
    {
        inside
    } else {
        edits::safe_relative(given)
            .ok_or_else(|| format!("{given:?} is not a path inside the project folder"))?
    };
    let abs = if rel.is_empty() {
        ws.root.clone()
    } else {
        ws.root.join(&rel)
    };
    let canonical_root = ws.root.canonicalize().map_err(|e| e.to_string())?;
    let mut probe = abs.as_path();
    loop {
        if let Ok(real) = probe.canonicalize() {
            if real.starts_with(&canonical_root) {
                return Ok(abs);
            }
            return Err(format!("{given:?} leads outside the project folder"));
        }
        match probe.parent() {
            Some(parent) => probe = parent,
            None => return Err(format!("{given:?} is not a path inside the project folder")),
        }
    }
}

fn relative(ws: &Workspace, abs: &Path) -> String {
    abs.strip_prefix(&ws.root)
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The text of a file as the editor would show it.
fn load(ws: &Workspace, abs: &Path) -> Result<String, String> {
    if let Some(unsaved) = ws.unsaved.get(abs) {
        return Ok(unsaved.clone());
    }
    let meta = std::fs::metadata(abs).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("that is not a file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("that file is too big to read".into());
    }
    let bytes = std::fs::read(abs).map_err(|e| e.to_string())?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err("that is a binary file".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_file(ws: &Workspace, input: &Value) -> Result<Done, String> {
    let path = text(input, "path").ok_or("read_file needs a path")?;
    let abs = resolve(ws, path)?;
    let body = load(ws, &abs)?;
    let lines: Vec<&str> = body.lines().collect();
    let total = lines.len();
    let first = number(input, "offset").unwrap_or(1).max(1) as usize;
    let limit = number(input, "limit").unwrap_or(2000).clamp(1, 20_000) as usize;
    let start = first - 1;
    let slice = lines.get(start..(start + limit).min(total)).unwrap_or(&[]);
    let joined = slice.join("\n");
    let shown = clip(&joined, MAX_READ_CHARS);
    let cut = shown.len() < joined.len();
    let end = if cut {
        start + shown.lines().count()
    } else {
        start + slice.len()
    };
    let mut content = if slice.is_empty() {
        format!(
            "{} has {total} lines; there is nothing at line {first}",
            relative(ws, &abs)
        )
    } else {
        format!(
            "{} (lines {first}-{end} of {total})\n{shown}",
            relative(ws, &abs)
        )
    };
    if !slice.is_empty() && (cut || end < total) {
        content.push_str(&format!(
            "\n[more follows: read again with offset {} to continue]",
            end + 1
        ));
    }
    Ok(Done::ok(content, format!("{} lines", slice.len())))
}

fn list_files(ws: &Workspace, input: &Value) -> Result<Done, String> {
    let dir = resolve(ws, text(input, "path").unwrap_or(""))?;
    if !dir.is_dir() {
        return Err("that is not a folder".into());
    }
    let never = AtomicBool::new(false);
    let files = codigo_workspace::walk::list_files(&dir, MAX_LISTED + 1, &never);
    let more = files.len() > MAX_LISTED;
    let base = relative(ws, &dir);
    let mut out: Vec<String> = files
        .iter()
        .take(MAX_LISTED)
        .map(|f| {
            let f = f.to_string_lossy().replace('\\', "/");
            if base.is_empty() {
                f
            } else {
                format!("{base}/{f}")
            }
        })
        .collect();
    let count = out.len();
    if more {
        out.push(format!(
            "[the list stops at {MAX_LISTED} files; list a subfolder for more]"
        ));
    }
    if out.is_empty() {
        out.push("[no files]".into());
    }
    Ok(Done::ok(out.join("\n"), format!("{count} files")))
}

fn search_files(ws: &Workspace, input: &Value) -> Result<Done, String> {
    let pattern = text(input, "pattern")
        .filter(|p| !p.is_empty())
        .ok_or("search needs a pattern")?;
    let dir = resolve(ws, text(input, "path").unwrap_or(""))?;
    let query = Query {
        pattern: pattern.to_owned(),
        regex: input.get("regex").and_then(Value::as_bool).unwrap_or(false),
        case_sensitive: input
            .get("case_sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        whole_word: false,
    };
    let mut options = SearchOptions::new(query);
    options.max_results = MAX_HITS + 1;
    let never = AtomicBool::new(false);
    let found = search(&dir, &options, &never)?;
    let base = relative(ws, &dir);
    let mut lines: Vec<String> = found
        .hits
        .iter()
        .take(MAX_HITS)
        .map(|h| {
            let p = h.path.to_string_lossy().replace('\\', "/");
            let p = if base.is_empty() {
                p
            } else {
                format!("{base}/{p}")
            };
            format!("{p}:{}: {}", h.line + 1, h.preview.trim())
        })
        .collect();
    let count = lines.len();
    if found.hits.len() > MAX_HITS || found.truncated {
        lines.push(format!(
            "[showing the first {MAX_HITS} matches; narrow the search]"
        ));
    }
    if lines.is_empty() {
        lines.push("[no matches]".into());
    }
    Ok(Done::ok(lines.join("\n"), format!("{count} matches")))
}

/// Write beside the file and rename over it, keeping the file's permissions: a failure leaves the
/// original as it was.
fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = path.with_file_name(format!(".{name}.codigo-tmp"));
    std::fs::write(&temp, content)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&temp, meta.permissions());
    }
    std::fs::rename(&temp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

fn guard_unsaved(ws: &Workspace, abs: &Path, shown: &str) -> Result<(), String> {
    if ws.unsaved.contains_key(abs) {
        Err(format!(
            "{shown} has changes in the editor that are not saved. Do not overwrite them: tell the person to save the file, then try again"
        ))
    } else {
        Ok(())
    }
}

fn edit_file(ws: &Workspace, input: &Value) -> Result<Done, String> {
    let path = text(input, "path").ok_or("edit_file needs a path")?;
    let old = text(input, "old_text").ok_or("edit_file needs old_text")?;
    let new = text(input, "new_text").ok_or("edit_file needs new_text")?;
    let abs = resolve(ws, path)?;
    let shown = relative(ws, &abs);
    guard_unsaved(ws, &abs, &shown)?;
    if old == new {
        return Err("old_text and new_text are the same, so nothing would change".into());
    }
    let body = load(ws, &abs)?;
    let range = edits::locate(&body, old).map_err(|e| match e {
        Locate::Missing => format!(
            "old_text is not in {shown}. Read the file again and copy the lines exactly as they are"
        ),
        Locate::Ambiguous(n) => format!(
            "old_text is in {shown} {n} times. Include more lines around it so that it is in the file once"
        ),
        Locate::Empty => "old_text is empty; to create a file use write_file".to_owned(),
    })?;
    let (Some(before), Some(after)) = (body.get(..range.start), body.get(range.end..)) else {
        return Err("the text could not be placed in the file".into());
    };
    let changed = format!("{before}{new}{after}");
    write_atomic(&abs, &changed).map_err(|e| format!("could not write {shown}: {e}"))?;
    let (removed, added) = edits::diff_lines(old, new);
    Ok(Done {
        ok: true,
        content: format!(
            "Edited {shown}: replaced {} lines with {}.",
            removed.len(),
            added.len()
        ),
        summary: format!("−{} +{}", removed.len(), added.len()),
        diff: Some((removed, added)),
    })
}

fn write_file(ws: &Workspace, input: &Value) -> Result<Done, String> {
    let path = text(input, "path").ok_or("write_file needs a path")?;
    let content = text(input, "content").ok_or("write_file needs content")?;
    if content.len() > MAX_WRITE_BYTES {
        return Err("that content is too big for one file write".into());
    }
    let abs = resolve(ws, path)?;
    let shown = relative(ws, &abs);
    if abs == ws.root || abs.is_dir() {
        return Err(format!("{shown} is a folder"));
    }
    guard_unsaved(ws, &abs, &shown)?;
    let existed = abs.exists();
    write_atomic(&abs, content).map_err(|e| format!("could not write {shown}: {e}"))?;
    let (_, added) = edits::diff_lines("", content);
    Ok(Done {
        ok: true,
        content: format!(
            "{} {shown} ({} lines).",
            if existed { "Rewrote" } else { "Created" },
            added.len()
        ),
        summary: format!(
            "{} · {} lines",
            if existed { "rewritten" } else { "new" },
            added.len()
        ),
        diff: Some((Vec::new(), added)),
    })
}

/// Escape sequences that colour or move the cursor are not text.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

/// The start and the end of long output, with what was left out said plainly.
fn shorten(output: &str) -> String {
    if output.len() <= OUTPUT_HEAD + OUTPUT_TAIL {
        return output.to_owned();
    }
    let head = clip(output, OUTPUT_HEAD);
    let mut from = output.len() - OUTPUT_TAIL;
    while from < output.len() && !output.is_char_boundary(from) {
        from += 1;
    }
    let tail = output.get(from..).unwrap_or("");
    let omitted = output.len() - head.len() - tail.len();
    format!("{head}\n[{omitted} characters left out]\n{tail}")
}

fn shell() -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.arg("/C");
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.arg("-c");
        c
    }
}

fn drain(
    mut pipe: impl Read + Send + 'static,
    sink: Arc<Mutex<Vec<u8>>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut all = sink.lock().unwrap_or_else(PoisonError::into_inner);
            if all.len() < MAX_CAPTURE {
                all.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
            }
        }
    })
}

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // The command ran in its own process group; stopping the group stops what it started.
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

fn run_command(ws: &Workspace, input: &Value, stop: &dyn Fn() -> bool) -> Result<Done, String> {
    let command = text(input, "command")
        .filter(|c| !c.trim().is_empty())
        .ok_or("run_command needs a command")?;
    let timeout = Duration::from_secs(
        number(input, "timeout_seconds")
            .unwrap_or(DEFAULT_TIMEOUT)
            .clamp(1, MAX_TIMEOUT),
    );
    let mut cmd = shell();
    cmd.arg(command)
        .current_dir(&ws.root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("CI", "1")
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start the command: {e}"))?;
    let sink = Arc::new(Mutex::new(Vec::new()));
    let readers: Vec<_> = [
        child.stdout.take().map(|p| drain(p, sink.clone())),
        child.stderr.take().map(|p| drain(p, sink.clone())),
    ]
    .into_iter()
    .flatten()
    .collect();
    let started = Instant::now();
    let mut how = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(e) => return Err(format!("could not wait for the command: {e}")),
        }
        if stop() {
            how = Some("stopped by the person");
        } else if started.elapsed() > timeout {
            how = Some("timed out");
        }
        if how.is_some() {
            kill_tree(&mut child);
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(30));
    };
    // A program left running in the background keeps the pipes open: do not wait for it for ever.
    let grace = Instant::now();
    while readers.iter().any(|r| !r.is_finished()) && grace.elapsed() < Duration::from_millis(600) {
        thread::sleep(Duration::from_millis(10));
    }
    let raw = sink.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let output = shorten(strip_ansi(&String::from_utf8_lossy(&raw)).trim_end());
    let (ok, line) = match (status, how) {
        (Some(s), _) if s.success() => (true, "exit code 0".to_owned()),
        (Some(s), _) => (
            false,
            format!(
                "exit code {}",
                s.code().map_or("?".to_owned(), |c| c.to_string())
            ),
        ),
        (None, Some(h)) => (false, h.to_owned()),
        (None, None) => (false, "did not finish".to_owned()),
    };
    let content = if output.is_empty() {
        format!("[{line}] (no output)")
    } else {
        format!("[{line}]\n{output}")
    };
    Ok(Done {
        ok,
        content,
        summary: line,
        diff: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().expect("dir");
        fs::create_dir_all(d.path().join("src")).expect("src");
        fs::write(d.path().join("src/main.rs"), "fn main() {\n    run();\n}\n").expect("main");
        fs::write(d.path().join("README.md"), "# App\n").expect("readme");
        let root = d.path().canonicalize().expect("root");
        (
            d,
            Workspace {
                root,
                unsaved: HashMap::new(),
            },
        )
    }

    fn go(w: &Workspace, name: &str, input: Value) -> Done {
        execute(w, name, &input, &|| false)
    }

    #[test]
    fn reads_lists_and_searches() {
        let (_d, w) = ws();
        let r = go(&w, "read_file", json!({"path": "src/main.rs"}));
        assert!(r.ok && r.content.contains("run();"), "{}", r.content);
        let part = go(
            &w,
            "read_file",
            json!({"path": "src/main.rs", "offset": 2, "limit": 1}),
        );
        assert!(part.content.contains("    run();") && !part.content.contains("fn main"));
        let l = go(&w, "list_files", json!({}));
        assert!(l.content.contains("src/main.rs") && l.content.contains("README.md"));
        let s = go(&w, "search", json!({"pattern": "RUN"}));
        assert!(s.content.contains("src/main.rs:2:"), "{}", s.content);
        let none = go(&w, "search", json!({"pattern": "zzzz"}));
        assert!(none.ok && none.content.contains("no matches"));
    }

    #[test]
    fn edits_change_the_file_once_and_say_why_when_they_cannot() {
        let (_d, w) = ws();
        let ok = go(
            &w,
            "edit_file",
            json!({"path": "src/main.rs", "old_text": "    run();", "new_text": "    start();\n    run();"}),
        );
        assert!(ok.ok, "{}", ok.content);
        assert_eq!(
            ok.diff.as_ref().map(|d| (d.0.len(), d.1.len())),
            Some((1, 2))
        );
        let now = fs::read_to_string(w.root.join("src/main.rs")).expect("read");
        assert_eq!(now, "fn main() {\n    start();\n    run();\n}\n");
        let missing = go(
            &w,
            "edit_file",
            json!({"path": "src/main.rs", "old_text": "nope", "new_text": "x"}),
        );
        assert!(!missing.ok && missing.content.contains("not in"));
        let twice = go(
            &w,
            "edit_file",
            json!({"path": "src/main.rs", "old_text": "();", "new_text": "();;"}),
        );
        assert!(!twice.ok && twice.content.contains("2 times"));
        let same = go(
            &w,
            "edit_file",
            json!({"path": "src/main.rs", "old_text": "fn", "new_text": "fn"}),
        );
        assert!(!same.ok);
        assert!(!w.root.join("src/.main.rs.codigo-tmp").exists());
    }

    #[test]
    fn writes_create_files_and_folders() {
        let (_d, w) = ws();
        let r = go(
            &w,
            "write_file",
            json!({"path": "src/new/mod.rs", "content": "a\nb\n"}),
        );
        assert!(r.ok, "{}", r.content);
        assert_eq!(
            fs::read_to_string(w.root.join("src/new/mod.rs")).expect("read"),
            "a\nb\n"
        );
        let again = go(
            &w,
            "write_file",
            json!({"path": "src/new/mod.rs", "content": "c\n"}),
        );
        assert!(again.content.starts_with("Rewrote"));
        let dir = go(&w, "write_file", json!({"path": "src", "content": "x"}));
        assert!(!dir.ok);
    }

    #[test]
    fn nothing_outside_the_project_can_be_reached() {
        let (d, w) = ws();
        for p in ["../x", "/etc/passwd", "a/../../b", "C:/x"] {
            let r = go(&w, "read_file", json!({"path": p}));
            assert!(!r.ok, "{p}");
            let w2 = go(&w, "write_file", json!({"path": p, "content": "x"}));
            assert!(!w2.ok, "{p}");
        }
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().expect("outside");
            fs::write(outside.path().join("secret.txt"), "s").expect("secret");
            std::os::unix::fs::symlink(outside.path(), d.path().join("link")).expect("link");
            let r = go(&w, "read_file", json!({"path": "link/secret.txt"}));
            assert!(!r.ok && r.content.contains("outside"), "{}", r.content);
            let w3 = go(
                &w,
                "write_file",
                json!({"path": "link/new.txt", "content": "x"}),
            );
            assert!(!w3.ok);
            assert!(!outside.path().join("new.txt").exists());
        }
        let _ = d;
    }

    #[test]
    fn a_file_with_unsaved_changes_is_read_as_it_is_in_the_editor_and_never_overwritten() {
        let (_d, mut w) = ws();
        w.unsaved
            .insert(w.root.join("README.md"), "# Edited in the editor\n".into());
        let r = go(&w, "read_file", json!({"path": "README.md"}));
        assert!(r.content.contains("Edited in the editor"));
        let e = go(
            &w,
            "edit_file",
            json!({"path": "README.md", "old_text": "Edited", "new_text": "X"}),
        );
        assert!(!e.ok && e.content.contains("not saved"));
        assert_eq!(
            fs::read_to_string(w.root.join("README.md")).expect("read"),
            "# App\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn commands_run_in_the_project_and_report_how_they_ended() {
        let (_d, w) = ws();
        let ok = go(&w, "run_command", json!({"command": "ls src && echo done"}));
        assert!(ok.ok && ok.content.contains("main.rs") && ok.content.contains("done"));
        let bad = go(
            &w,
            "run_command",
            json!({"command": "echo oops >&2; exit 3"}),
        );
        assert!(!bad.ok && bad.content.contains("exit code 3") && bad.content.contains("oops"));
        let slow = go(
            &w,
            "run_command",
            json!({"command": "sleep 30", "timeout_seconds": 1}),
        );
        assert!(!slow.ok && slow.content.contains("timed out"));
        let stopped = execute(&w, "run_command", &json!({"command": "sleep 30"}), &|| true);
        assert!(!stopped.ok && stopped.content.contains("stopped"));
    }

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let long = format!("{}MIDDLE{}", "a".repeat(30_000), "z".repeat(30_000));
        let short = shorten(&long);
        assert!(short.len() < 21_000 && short.starts_with("aaa") && short.ends_with("zzz"));
        assert!(short.contains("characters left out"));
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m\r\n"), "red\n");
    }

    #[test]
    fn hostile_arguments_never_panic() {
        let (_d, w) = ws();
        for name in [
            "read_file",
            "list_files",
            "search",
            "edit_file",
            "write_file",
            "run_command",
            "nope",
        ] {
            for input in [
                Value::Null,
                json!({}),
                json!({"path": 5, "pattern": [], "command": {}}),
                json!({"path": "é/\u{0}", "pattern": "(", "regex": true, "old_text": "", "new_text": "", "content": "", "command": " "}),
                json!({"path": "src/main.rs", "offset": 99999999, "limit": 0}),
                json!({"path": "src/main.rs", "offset": -1}),
            ] {
                let _ = go(&w, name, input);
            }
        }
    }
}
