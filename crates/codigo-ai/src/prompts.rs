// SPDX-License-Identifier: MIT OR Apache-2.0
//! What Código asks, and how it reads the answer.

/// The text sent along as context is capped so one huge file cannot become one huge bill.
pub const MAX_CONTEXT: usize = 48_000;

/// Always the first instruction.
pub const SYSTEM: &str = "You are the assistant inside Código, a code editor. You can see the \
project the person has open: the file in the editor, their selection, the other open files, an \
outline of the folder and any file they mention with @. Answer briefly and concretely, about that \
code. Never invent APIs or files; say when you are unsure.\n\n\
To change code in a project file, write one fenced block per file whose first line is `edit` and \
the file's path relative to the project folder, holding one or more pairs of the old lines and the \
new ones, copied exactly from the file:\n\
```edit src/main.rs\n<<<<<<< SEARCH\nold lines\n=======\nnew lines\n>>>>>>> REPLACE\n```\n\
Each SEARCH must appear exactly once in the file, so include enough lines around the change. To \
create a new file, write a block whose first line is `create` and the path, then the whole \
file. Say in a sentence or two what changed and why. Do not paste a whole file back to change a \
few lines. When the message gives you code to work on and asks for a replacement, reply with the \
complete replacement in one plain fenced code block instead.";

/// A job the person can ask for from the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Explain,
    Fix,
    Refactor,
    Document,
    Test,
}

impl Task {
    fn instruction(self) -> &'static str {
        match self {
            Task::Explain => "Explain what this code does and point out anything surprising.",
            Task::Fix => {
                "Find the bug or the weakest part of this code and fix it. Explain the fix."
            }
            Task::Refactor => {
                "Refactor this code to be clearer and simpler without changing what it does."
            }
            Task::Document => {
                "Add documentation comments in this language's usual style. Do not change the code."
            }
            Task::Test => "Write tests for this code in the project's usual test style.",
        }
    }
}

/// Cut `text` to at most `max` bytes at a character boundary.
pub fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}

/// A fenced block holding code to talk about.
pub fn fenced(language: &str, code: &str) -> String {
    let code = clip(code, MAX_CONTEXT);
    // A fence longer than any run of backticks inside cannot be closed early by the code.
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in code.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{code}\n{fence}")
}

/// The question for a task about `code` in `file`.
pub fn ask(task: Task, file: &str, language: &str, code: &str) -> String {
    format!(
        "{}\n\nFile: {file}\n\n{}",
        task.instruction(),
        fenced(language, code)
    )
}

/// The first fenced code block of an answer: the replacement text, without the fences.
pub fn first_code_block(reply: &str) -> Option<String> {
    let mut lines = reply.lines();
    let mut fence_len = 0usize;
    for line in lines.by_ref() {
        let t = line.trim_start();
        let n = t.chars().take_while(|c| *c == '`').count();
        if n >= 3 {
            fence_len = n;
            break;
        }
    }
    if fence_len == 0 {
        return None;
    }
    let mut code = Vec::new();
    for line in lines {
        let t = line.trim();
        let n = t.chars().take_while(|c| *c == '`').count();
        if n >= fence_len && t.chars().all(|c| c == '`') {
            return Some(code.join("\n"));
        }
        code.push(line);
    }
    // An answer cut off before the closing fence still has its code.
    (!code.is_empty()).then(|| code.join("\n"))
}

/// The first instruction when the assistant works as an agent, with tools.
pub const AGENT_SYSTEM: &str = "You are the assistant inside Código, a code editor, working as an \
agent in the project the person has open. You have tools to list and read files, search, edit \
files, create files and run shell commands in the project folder, and tools of the editor itself: \
what is open and selected, problems, look_up, rename_symbol, format_file and quality.\n\n\
Act directly. When the person asks you to work on something, do it with the tools: do not \
describe what you would do, do not propose changes for them to apply, and do not ask for \
permission before each step. Ask a question only when something essential is truly unclear, or \
before a step that cannot be undone. The person can see every step you take and can stop you.\n\n\
Look before you change: read the files you are about to edit and search for how the code is \
used. Make small, precise changes with edit_file (old_text must match the file exactly and \
appear once); use write_file for new files. After changing code, build, test or lint it with \
run_command when the project has a way to, and fix what breaks; problems tells you sooner what a \
change broke. For names in code use look_up and rename_symbol before search and repeated edits. \
When an edit says the file has unsaved changes, your change is in the editor and not on disk, so \
commands do not see it until it is saved. Keep going until the work is \
done, then finish with a short summary of what you changed and anything left. Do not paste whole \
files in your answers.\n\n\
Never invent files, functions or APIs: check. Stay inside the project folder. Answer in the \
language the person writes in. Format answers in Markdown: **bold**, lists and `code`, with no \
HTML.";
