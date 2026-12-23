# Roadmap

Código aims to be an editor you can work in all day, in any language, with an AI beside you. This
file lists what exists and what does not. Nothing under "Next" is available yet.

## Exists (0.12)

Editor core (multi-cursor, find and replace, word wrap, undo, encodings you can reopen and save with, line ending and indentation conversion), tree-sitter highlighting
for 15 languages, explorer with git status, quick open, project search, command palette, session
restore, language server diagnostics, hover, completion, go to definition, type definition, implementations, references, next and previous problem, rename, format, quick fixes, go to symbol, snippets, a minimap and a split editor, the Engineering suite look (IBM Plex type and shared panels), a drawn symbol per file type in the explorer and tabs, a right-click menu in the explorer (new, rename, cut, copy, paste, duplicate, copy path, delete, analyse one file or folder; drag and drop to move or copy, also from other programs; `F2` and `Del`), a terminal and run console with Run, Stop and Terminal buttons in the top bar, a Problems panel, a debugger (breakpoints with conditions and log messages, stepping, stack, variables and evaluation through `lldb-dap`, GDB, `dlv` and `debugpy`), Git in the window (changes, diffs, stage, commit, branches, fetch, pull, push), GitHub and GitLab in the window (clone, pull requests and merge requests, issues and reviews, with the services' own marks), a large Preferences window with colour themes and fonts, files that open at once, Run and Debug in any project, AI assistants (an agent that edits files and runs commands with approvals only for dangerous things, chat that sees your code and proposes edits you accept or reject, explain, fix, refactor, document and tests through Anthropic, OpenAI, Ollama or a compatible server, keys in the keyring), stash, merge and conflict resolution, staging by hunk, blame at the end of the line, creating a pull request and comments on a diff line, a Windows installer (MSI), code quality and security analysis, a New Nodalia app template, code folding, sticky scroll, bracket and occurrence highlighting, expand selection, a navigation history, text transforms, replace across the project, your own keyboard shortcuts (`keybindings.json`), VS Code theme import, an interface in 22 languages (English, Spanish and the Latin and Cyrillic ones), Nodalia Design themes, Linux global menu, update check.

## Next, in this order

1. **Language servers (LSP).** Diagnostics, hover, completion, go to definition, references, rename
   and formatting, with servers started per language from the user's PATH or settings. The
   `codigo-lsp` crate (protocol client, off-thread transport, server registry) and the engine's
   `Hub` run: diagnostics show as underlines, tooltips and status bar counts, and hover, completion,
   go to definition, references, rename, formatting and quick fixes (`Ctrl+.`: the server's fixes
   and refactorings for the caret or selection, applied as reviewable edits) work. parameter hints while typing a call (`(` and `,`, or `Ctrl+Shift+,`) show the active
   parameter, and `Ctrl+R` lists the file's symbols (functions, types, methods, nested as the server
   sends them) to jump to. Still to do: semantic tokens and inlay hints.
2. **Run console and integrated terminal.** The pty-backed terminal panel (`codigo-term`) with
   tabs, and a run console for run, build, test and check with clickable errors, exist. Still to
   do: tasks defined per project, problem matchers for more output formats, split terminals,
   and keeping terminals across restarts.
3. **Code quality and security, built in.** The direct analysis exists: Código's own rules for
   secrets, unsafe patterns, Rust panics, long and complex functions and duplication, in a Quality
   panel with a gate. Still to do: the language servers' diagnostics and each language's own
   linters (clippy and others) in the same panel, dependency advisories, more languages' rules,
   findings in the editor margin, per-project rule settings, and fixes that apply from the editor.
4. **Tools for building Nodalia apps.** A project template (New Nodalia app) and the Nodalia
   engineering-rule checks in the Quality panel (colours from tokens, strings through `tr()`,
   Spanish table complete, licence headers) exist. Still to do: more templates (GTK, a server),
   a component and theme preview, helpers for tokens and icons, and checks for the remaining
   rules (no unwrap in a crate without the lint, wasm builds, assets in `ATTRIBUTION.md`).
5. **AI assistants** are in (chat that sees the open file, the selection, the open tabs and the
   project's file list; `@file` mentions; edits proposed as a diff per file, with Apply, Reject and
   Apply all, undoable in an open file; explain, fix, refactor, document and write tests; the
   provider and key chosen by the user, the key kept in the system's keyring), and so is an agent
   that reads and edits files and runs commands in the project on its own, with approvals only for
   dangerous things (Preferences: Everything, Dangerous things or Nothing) and replies drawn as
   Markdown. The agent has the editor's own tools (unsaved text, problems, references, rename,
   format, quality), and other agents reach the same ones in the open window over MCP
   (`codigo --mcp`, off by default). Also in: grey suggestions as you type that Tab accepts (off by default, optional
   cheaper model, `Ctrl+Alt+Space` asks for one), *Edit with AI* on the selection or the line
   (`Ctrl+K`, one undo step), a commit message written from the staged changes, a review of the
   staged or working changes, `@codebase` to search the whole project for the question, and a
   sparkle button on a failed run in the console that asks the assistant to fix the error (it
   also works on the lines you select, and as a palette command), and the next edit: after a
   pause, when your change looks needed on one other line, that line's new text shows at its end
   and `Tab` applies it (off by default, one line at a time, one undo step, and the next one is
   offered after you accept). Still to do: next edits of more than one line, an embeddings index,
   and trying the real Anthropic and OpenAI services and the keyring.
6. **Git in the editor** is in (changes, diffs, stage by hunk, commit, branches, push and pull,
   stash, merge and conflict resolution, blame at the end of the line, and GitHub pull requests,
   issues, cloning, creating a pull request and line comments on a diff); still to do: trying the
   GitHub writes against a real repository, a blame gutter, and a three-way merge editor.
7. **Debugging** is in (see above); still to do: watches that persist,
   breakpoints that follow edits, tried-and-tested Go and Python sessions, and launch
   configurations. Also here: a memory budget for very large files. Snippets, a split editor and a
   minimap exist; still to do for them: more than two panes, drag a tab to split, and snippets from
   extensions.
8. **Distribution**: the packages exist (AppImage, .deb, .rpm, tarball, a macOS DMG with its own
   install window, and for Windows a per-user MSI and a portable zip); still to do: the website
   page and a Nodalia Launcher entry.

## Known gaps

- Highlighting covers the 15 languages above; other grammars are added as they are needed.
- A 45 MB, million-line file takes about 1.3 GB of memory with highlighting on and parses on
  load; large files need lighter parsing and a memory budget.
- The editor draws a fixed-width cell grid; proportional fonts are not supported.
- No right-to-left layout yet.
