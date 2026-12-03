// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Linux desktop's global menu: Código's menus (`menu.rs`) handed to the shared
//! `nodalia-global-menu` exporter, which puts them in the desktop's top bar (Nodalia's). The
//! hamburger menu stays in the window either way: the global menu only adds to it.
//!
//! A window on Wayland has no global id, so only a registrar that pairs a menu with its window by
//! process can show it: Nodalix's. With any other registrar, or none, nothing is registered.

use nodalia_global_menu::{Entry as Item, Menu};

use crate::menu::{self, Entry};

/// The exported menu, kept alive with its connection.
pub struct GlobalMenu {
    exporter: nodalia_global_menu::GlobalMenu,
}

impl GlobalMenu {
    /// The items chosen in the desktop's top bar since the last call, by command id.
    pub fn take(&self) -> Vec<String> {
        self.exporter.take()
    }
}

/// `tree` as the exporter's menus: `-` is a separator and an item's id is its command id.
fn to_menus(tree: &[(&str, Vec<Entry>)]) -> Vec<Menu> {
    tree.iter()
        .map(|(title, items)| {
            let entries = items
                .iter()
                .map(|(label, id)| {
                    if *label == "-" {
                        Item::Separator
                    } else {
                        Item::action(*id, *label)
                    }
                })
                .collect();
            Menu::new(*title, entries)
        })
        .collect()
}

fn menus() -> Vec<Menu> {
    to_menus(&menu::tree())
}

/// Export the menus and register them with the desktop's registrar, now and whenever a registrar
/// appears. `None` off Wayland, or without a session bus.
pub fn install(ctx: &egui::Context, wayland: bool) -> Option<GlobalMenu> {
    if !wayland {
        return None;
    }
    let wake = ctx.clone();
    let exporter = nodalia_global_menu::GlobalMenu::start(&menus(), move || wake.request_repaint());
    match &exporter {
        Some(_) => tracing::info!("global menu: exported"),
        None => tracing::info!("global menu: no session bus"),
    }
    exporter.map(|exporter| GlobalMenu { exporter })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codigo_comes_first_and_separators_map() {
        let out = menus();
        assert_eq!(out.len(), menu::tree().len());
        assert_eq!(out.first().map(|m| m.title.as_str()), Some("Código"));
        let entries = out
            .first()
            .map(|m| m.entries.as_slice())
            .unwrap_or_default();
        assert!(
            matches!(entries.first(), Some(Item::Action(a)) if a.label == crate::i18n::tr("About Código"))
        );
        assert!(matches!(entries.get(1), Some(Item::Separator)));
    }

    #[test]
    fn preferences_is_exported_by_its_command_id() {
        let has = menus()
            .iter()
            .flat_map(|m| &m.entries)
            .any(|e| matches!(e, Item::Action(a) if a.id == "app.preferences"));
        assert!(has);
    }
}
