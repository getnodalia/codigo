// SPDX-License-Identifier: MIT OR Apache-2.0
//! Home: the start screen, drawn as in the other Engineering apps: a navigation island and,
//! beside it, the cards that start something and the folders opened last. It takes the whole
//! window, so no panel or run button with nothing to work on shows around it.

use std::path::{Path, PathBuf};

use codigo_engine::Cmd;
use egui::Ui;
use nodalia_theme::creator::Look;
use nodalia_theme::engineering::{self as eng, RecentDocument, StartCard};
use nodalia_theme::office::{self, Entry, Nav};

use crate::i18n::{tr, trf};

/// What Home asked for.
pub enum HomeAction {
    Run(Cmd),
    Project(PathBuf),
    /// Leave Home for the folder and tabs that are open.
    Back,
}

/// The ids of the navigation rows.
const HOME: &str = "home";
const OPEN_FOLDER: &str = "open-folder";
const OPEN_FILE: &str = "open-file";
const PREFERENCES: &str = "preferences";

/// How many recent folders the page lists.
const RECENT: usize = 12;

/// The start cards and what each one runs, in the order they are drawn.
fn cards() -> [(StartCard<'static>, Cmd); 4] {
    let card = |icon, name, detail| StartCard { icon, name, detail };
    [
        (
            card("folder", tr("Open folder…"), tr("A whole project")),
            Cmd::OpenFolder,
        ),
        (
            card("open", tr("Open file…"), tr("From your computer")),
            Cmd::OpenFile,
        ),
        (
            card("new", tr("New file"), tr("An empty page")),
            Cmd::NewFile,
        ),
        (
            card(
                "branch",
                tr("Clone repository…"),
                tr("From GitHub or a link"),
            ),
            Cmd::CloneRepository,
        ),
    ]
}

/// A folder's name and where it is.
fn name_and_place(path: &Path) -> (String, String) {
    let whole = || path.display().to_string();
    (
        path.file_name()
            .map_or_else(whole, |n| n.to_string_lossy().into_owned()),
        path.parent()
            .map_or_else(String::new, |p| p.display().to_string()),
    )
}

/// Draw Home in the whole of `ui`. `open` says whether a folder or a tab waits behind it.
pub fn show(ui: &mut Ui, look: &Look, recent: &[PathBuf], open: bool) -> Option<HomeAction> {
    let eng_look = crate::ui::eng_look(look);
    let home = eng::home_look(&eng_look);
    let nav = Nav {
        back: if open { tr("Back to the editor") } else { "" },
        top: vec![Entry::item(HOME, tr("Home"), "home")],
        bottom: vec![
            Entry::item(OPEN_FOLDER, tr("Open folder…"), "folder"),
            Entry::item(OPEN_FILE, tr("Open file…"), "open"),
            Entry::item(PREFERENCES, tr("Preferences"), "settings"),
        ],
        selected: Some(HOME),
    };
    let (cards, commands): (Vec<_>, Vec<_>) = cards().into_iter().unzip();
    let folders: Vec<&PathBuf> = recent.iter().take(RECENT).collect();
    let names: Vec<_> = folders.iter().map(|p| name_and_place(p)).collect();
    let list: Vec<RecentDocument> = names
        .iter()
        .map(|(name, folder)| RecentDocument {
            name,
            folder,
            when: "",
            icon: "folder",
            thumbnail: None,
        })
        .collect();
    let icon = crate::icon::texture(ui.ctx(), 52.0);
    let version = trf("Version {}", &[env!("CARGO_PKG_VERSION")]);
    let (mut card, mut folder) = (None, None);
    let entry = office::file_view(ui, &home, &nav, |ui| {
        eng::home_header(ui, &eng_look, Some(icon.id()), crate::app::NAME, &version);
        office::section(ui, &home, tr("Start"), |ui| {
            card = eng::start_cards(ui, &eng_look, &cards);
        });
        office::section(ui, &home, tr("Recent folders"), |ui| {
            folder =
                eng::recent_documents(ui, &eng_look, &list, tr("Folders you open appear here."));
        });
    });
    if let Some(path) = folder.and_then(|i| folders.get(i)) {
        return Some(HomeAction::Project((*path).clone()));
    }
    if let Some(cmd) = card.and_then(|i| commands.get(i)) {
        return Some(HomeAction::Run(*cmd));
    }
    match entry.as_deref() {
        Some(office::BACK) => Some(HomeAction::Back),
        Some(OPEN_FOLDER) => Some(HomeAction::Run(Cmd::OpenFolder)),
        Some(OPEN_FILE) => Some(HomeAction::Run(Cmd::OpenFile)),
        Some(PREFERENCES) => Some(HomeAction::Run(Cmd::Preferences)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_shown_by_its_name_and_where_it_is() {
        let (name, place) = name_and_place(Path::new("/home/ana/projects/site"));
        assert_eq!(
            (name.as_str(), place.as_str()),
            ("site", "/home/ana/projects")
        );
        assert_eq!(name_and_place(Path::new("/")), ("/".into(), String::new()));
    }

    #[test]
    fn home_draws_with_nothing_open_and_with_folders_to_go_back_to() {
        let look = Look::new(eng::palette(
            nodalia_theme::Mode::Dark,
            nodalia_theme::Accent::Codigo,
        ));
        let ctx = egui::Context::default();
        eng::install_fonts(&ctx);
        for (recent, open) in [(vec![], false), (vec![PathBuf::from("/a/b"); 30], true)] {
            let mut asked = None;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                asked = show(ui, &look, &recent, open);
            });
            out.textures_delta.clear();
            assert!(asked.is_none(), "nothing was clicked");
        }
    }
}
