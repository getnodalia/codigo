# Architecture

```text
apps/codigo              egui app: window, editor widget, explorer, overlays, menus, translations
crates/codigo-engine     documents (buffer + syntax + file), commands, settings, session
crates/codigo-syntax     languages and tree-sitter highlighting
crates/codigo-lsp        language server client (protocol, off-thread transport, server registry)
crates/codigo-workspace  folder walk, tree, fuzzy matching, project search, git status
crates/codigo-text       rope buffer, selections, edits, history, motions, search, encodings
```

Dependencies point down only. The engine knows nothing about egui, so another front end (a terminal
client, a headless tool) can drive the same documents and commands.

## Text

A `Buffer` wraps a rope and addresses text in chars. Selections are ranges with a head; several can
exist at once and every edit applies to all of them in one history step. Search runs on the rope
without copying it.

## Drawing the editor

The editor is a fixed-cell grid (`layout.rs`): only the rows in the viewport are laid out and
painted, so cost follows the screen, not the file. Word wrap needs every line's height up front, so
it is switched off past `WRAP_LINE_LIMIT` lines. Highlight spans are requested only for visible
lines and cached per document version.

## Commands

`Cmd` is the single list of actions: id, label, menu, default shortcut. The palette, the menus, the
global menu and key handling all dispatch the same values.

## Agents

One set of tools (`codigo-ai`'s `tools`), two ways in. The Assistant panel runs the model's loop on
a thread and `door.rs` serves programs outside over MCP: `codigo --mcp` is a pipe between their
stdin and stdout and the open window, through the shared `nodalia-assistant` crate (loopback, a
secret per launch, off unless Preferences allows it). Both ask with the same policy and show
the same steps. `desk.rs` answers what needs the window: an open tab's text, the language
servers, the quality panel. A call that has to wait is a `Work` stepped once per frame, so the UI
thread never blocks; what nobody has open goes to the sandboxed file tools. The door answers "still
running" before the client's own limit, and the same call again brings the result.

## Settings and session

`Settings` and `SessionState` are JSON files in the config directory (`CODIGO_CONFIG_DIR` overrides
it). Every field has a default and a sanitising pass, so a file from another version, or a broken
one, never stops the app from starting.
