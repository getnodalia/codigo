// SPDX-License-Identifier: MIT OR Apache-2.0
//! The person's own keyboard shortcuts, read from `keybindings.json`.
//!
//! The file is an object from a command id to the keys it should have, written the way the
//! interface shows them (`"edit.upperCase": "Ctrl+Alt+U"`). An empty string takes the shortcut
//! away from a command. A shortcut given to one command is taken from whichever other command
//! had it, unless that one has a shortcut of its own in the file.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::command::{Cmd, Key, Shortcut};

impl Shortcut {
    /// Read `Ctrl+Shift+P` (or `Cmd`, `Primary`, `Alt`, `Option`, `Shift`, joined by `+`).
    /// `None` when a part is not a modifier or the last part is not a key.
    pub fn parse(text: &str) -> Option<Shortcut> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        // The key may itself be `+`, as in `Ctrl++`.
        let (mods, key) = match text.strip_suffix("++") {
            Some(m) => (m.to_owned(), "+"),
            None => match text.rsplit_once('+') {
                Some((m, k)) if !k.is_empty() => (m.to_owned(), k),
                _ => (String::new(), text),
            },
        };
        let (mut primary, mut shift, mut alt) = (false, false, false);
        for part in mods.split('+').filter(|p| !p.trim().is_empty()) {
            match part.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" | "command" | "primary" | "mod" => primary = true,
                "shift" => shift = true,
                "alt" | "option" | "opt" => alt = true,
                _ => return None,
            }
        }
        Some(Shortcut::new(
            primary,
            shift,
            alt,
            Key::from_label(key.trim())?,
        ))
    }
}

/// What a `keybindings.json` changes, ready to apply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    /// Commands whose shortcut differs from the default; `None` means none at all.
    changed: HashMap<Cmd, Option<Shortcut>>,
    /// What was wrong in the file, one line each, for the person to fix.
    pub problems: Vec<String>,
}

impl Keymap {
    /// Read the file's text. Entries that cannot be understood are listed in `problems` and
    /// ignored; the rest still apply.
    pub fn parse(text: &str) -> Keymap {
        let mut map = Keymap::default();
        if text.trim().is_empty() {
            return map;
        }
        let value: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                map.problems.push(e.to_string());
                return map;
            }
        };
        let Some(object) = value.as_object() else {
            map.problems
                .push("keybindings.json must be an object".to_owned());
            return map;
        };
        let mut wanted: Vec<(Cmd, Option<Shortcut>)> = Vec::new();
        for (id, keys) in object {
            let Some(cmd) = Cmd::from_id(id) else {
                map.problems.push(format!("unknown command {id}"));
                continue;
            };
            match keys {
                serde_json::Value::Null => wanted.push((cmd, None)),
                serde_json::Value::String(k) if k.trim().is_empty() => wanted.push((cmd, None)),
                serde_json::Value::String(k) => match Shortcut::parse(k) {
                    Some(s) => wanted.push((cmd, Some(s))),
                    None => map.problems.push(format!("{id}: cannot read the keys {k}")),
                },
                _ => map.problems.push(format!("{id}: expected text")),
            }
        }
        // Whoever is given a shortcut takes it from the command that had it.
        let explicit: Vec<Cmd> = wanted.iter().map(|(c, _)| *c).collect();
        for (cmd, keys) in &wanted {
            map.changed.insert(*cmd, *keys);
        }
        for (cmd, keys) in &wanted {
            let Some(keys) = keys else { continue };
            for other in Cmd::ALL {
                if other != cmd
                    && !explicit.contains(other)
                    && other.default_shortcut() == Some(*keys)
                {
                    map.changed.insert(*other, None);
                }
            }
        }
        // Two commands given the same keys in the file: the first in the table wins.
        let mut seen: HashMap<Shortcut, Cmd> = HashMap::new();
        for cmd in Cmd::ALL {
            if let Some(Some(s)) = map.changed.get(cmd).copied() {
                if let Some(first) = seen.get(&s) {
                    map.problems.push(format!(
                        "{} and {} are both bound to {}",
                        first.id(),
                        cmd.id(),
                        s.label(false)
                    ));
                    map.changed.insert(*cmd, None);
                } else {
                    seen.insert(s, *cmd);
                }
            }
        }
        map
    }

    /// The shortcut `cmd` has under this map.
    pub fn shortcut(&self, cmd: Cmd) -> Option<Shortcut> {
        match self.changed.get(&cmd) {
            Some(keys) => *keys,
            None => cmd.default_shortcut(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
    }

    /// Whether the person changed the shortcut of `cmd`.
    pub fn is_customised(&self, cmd: Cmd) -> bool {
        self.changed.contains_key(&cmd)
    }
}

static ACTIVE: RwLock<Option<Keymap>> = RwLock::new(None);

/// Make `map` the shortcuts in force everywhere (`Cmd::shortcut`).
pub fn install(map: Keymap) {
    let mut guard = ACTIVE.write().unwrap_or_else(|e| e.into_inner());
    *guard = (!map.is_empty()).then_some(map);
}

/// The shortcut set for `cmd` by the person, if they set one (`Some(None)` is "none at all").
pub(crate) fn lookup(cmd: Cmd) -> Option<Option<Shortcut>> {
    let guard = ACTIVE.read().unwrap_or_else(|e| e.into_inner());
    guard.as_ref()?.changed.get(&cmd).copied()
}

/// The file the shortcuts are read from.
pub fn file() -> Option<std::path::PathBuf> {
    crate::paths::config_dir().map(|d| d.join("keybindings.json"))
}

/// Read `keybindings.json`; a missing file is no changes.
pub fn load() -> Keymap {
    let Some(path) = file() else {
        return Keymap::default();
    };
    std::fs::read_to_string(path).map_or_else(|_| Keymap::default(), |t| Keymap::parse(&t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_read_the_way_they_are_shown() {
        let s = Shortcut::parse("Ctrl+Shift+P").expect("parsed");
        assert_eq!(s, Shortcut::new(true, true, false, Key::P));
        assert_eq!(
            Shortcut::parse("cmd+alt+left"),
            Some(Shortcut::new(true, false, true, Key::Left))
        );
        assert_eq!(
            Shortcut::parse("F5"),
            Some(Shortcut::new(false, false, false, Key::F5))
        );
        assert_eq!(
            Shortcut::parse("Ctrl++"),
            Some(Shortcut::new(true, false, false, Key::Plus))
        );
        for cmd in Cmd::ALL {
            if let Some(s) = cmd.default_shortcut() {
                assert_eq!(Shortcut::parse(&s.label(false)), Some(s), "{}", cmd.id());
            }
        }
        assert_eq!(Shortcut::parse(""), None);
        assert_eq!(Shortcut::parse("Hyper+P"), None);
        assert_eq!(Shortcut::parse("Ctrl+"), None);
        assert_eq!(Shortcut::parse("Ctrl+Nothing"), None);
    }

    #[test]
    fn a_binding_replaces_the_default_and_takes_the_keys_from_their_owner() {
        let m =
            Keymap::parse(r#"{"edit.upperCase": "Ctrl+Alt+U", "edit.find": "Ctrl+Shift+Alt+F"}"#);
        assert!(m.problems.is_empty(), "{:?}", m.problems);
        assert_eq!(
            m.shortcut(Cmd::UpperCase),
            Some(Shortcut::new(true, false, true, Key::U))
        );
        assert_eq!(
            m.shortcut(Cmd::Find),
            Some(Shortcut::new(true, true, true, Key::F))
        );
        assert_eq!(m.shortcut(Cmd::Save), Cmd::Save.default_shortcut());

        // Giving Save's keys to another command takes them from Save.
        let m = Keymap::parse(r#"{"edit.upperCase": "Ctrl+S"}"#);
        assert_eq!(m.shortcut(Cmd::Save), None);
        assert_eq!(
            m.shortcut(Cmd::UpperCase),
            Some(Shortcut::new(true, false, false, Key::S))
        );
        // ... unless Save is given its own in the same file.
        let m = Keymap::parse(r#"{"edit.upperCase": "Ctrl+S", "file.save": "Ctrl+Alt+S"}"#);
        assert_eq!(
            m.shortcut(Cmd::Save),
            Some(Shortcut::new(true, false, true, Key::S))
        );
    }

    #[test]
    fn an_empty_value_removes_a_shortcut() {
        let m = Keymap::parse(r#"{"file.quit": "", "file.save": null}"#);
        assert_eq!(m.shortcut(Cmd::Quit), None);
        assert_eq!(m.shortcut(Cmd::Save), None);
        assert!(m.is_customised(Cmd::Quit));
    }

    #[test]
    fn mistakes_are_reported_and_the_rest_still_applies() {
        let m = Keymap::parse(
            r#"{"no.such": "Ctrl+Q", "edit.upperCase": "Ctrl+Nothing", "edit.lowerCase": 5, "edit.titleCase": "Ctrl+Alt+T"}"#,
        );
        assert_eq!(m.problems.len(), 3, "{:?}", m.problems);
        assert_eq!(
            m.shortcut(Cmd::TitleCase),
            Some(Shortcut::new(true, false, true, Key::T))
        );
        assert_eq!(m.shortcut(Cmd::UpperCase), None);
        assert!(!Keymap::parse("{ not json").problems.is_empty());
        assert!(!Keymap::parse("[1]").problems.is_empty());
        assert!(Keymap::parse("").problems.is_empty());
    }

    #[test]
    fn two_commands_given_the_same_keys_do_not_both_get_them() {
        let m =
            Keymap::parse(r#"{"edit.upperCase": "Ctrl+Alt+U", "edit.lowerCase": "Ctrl+Alt+U"}"#);
        assert_eq!(m.problems.len(), 1);
        let bound = [Cmd::UpperCase, Cmd::LowerCase]
            .iter()
            .filter(|c| m.shortcut(**c).is_some())
            .count();
        assert_eq!(bound, 1);
    }

    #[test]
    fn the_installed_map_is_what_commands_report() {
        install(Keymap::parse(r#"{"edit.transpose": "Ctrl+Alt+Shift+T"}"#));
        assert_eq!(
            Cmd::TransposeCharacters.shortcut(),
            Some(Shortcut::new(true, true, true, Key::T))
        );
        install(Keymap::default());
        assert_eq!(Cmd::TransposeCharacters.shortcut(), None);
    }
}
