// SPDX-License-Identifier: MIT OR Apache-2.0
//! The file tree's context menu (right click on a file, a folder or the empty space) and what it
//! does: new file and folder, rename, cut, copy and paste, duplicate, copy path, show in the file
//! manager, delete, and analyse the quality of just that file or folder.
//!
//! The menu only draws and says what was chosen ([`Action`]); [`run`] does it. Everything that
//! touches the disk runs on a worker thread and comes back as a [`Done`], so a big folder never
//! stops the window.

use std::io;
use std::path::{Path, PathBuf};

use codigo_workspace::fileops;
use egui::{Align, Align2, FontId, Key, Layout, Modifiers, Pos2, Rect, Response};
use nodalia_theme::creator::{self as cr, Look};
use nodalia_theme::engineering::menu;
use nodalia_theme::font_size;
use nodalia_theme::for_egui::color;

use crate::app::{App, Msg};
use crate::i18n::{tr, trf};
use crate::overlays::{heading, modal, Overlay, Shown};

/// What a row stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub is_dir: bool,
}

impl Item {
    /// The folder things made "here" go in: the folder itself, or the one a file is in.
    fn dir(&self) -> PathBuf {
        if self.is_dir {
            self.path.clone()
        } else {
            self.path
                .parent()
                .map_or_else(PathBuf::new, Path::to_path_buf)
        }
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    }
}

/// What was chosen in the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open(PathBuf),
    NewFile(Item),
    NewFolder(Item),
    Cut(Item),
    Copy(Item),
    Paste(Item),
    Duplicate(Item),
    CopyPath(PathBuf),
    CopyRelativePath(PathBuf),
    Reveal(Item),
    Rename(Item),
    Delete(Item),
    /// `None` is the whole project.
    Analyze(Option<PathBuf>),
    /// A row was dragged onto a folder: moved there, or copied when a modifier was held.
    DropOn {
        item: Item,
        dir: PathBuf,
        copy: bool,
    },
}

/// The file or folder that Cut or Copy picked, waiting for Paste.
#[derive(Clone, Debug)]
pub struct Clip {
    item: Item,
    cut: bool,
}

/// Where the right click landed.
pub enum Target<'a> {
    Row(&'a Item),
    /// The empty space of the tree: the project folder itself.
    Empty(&'a Path),
}

/// The context menu of `response`, which is a row of the tree or its empty space.
pub fn context_menu(
    response: &Response,
    look: &Look,
    target: &Target,
    can_paste: bool,
) -> Option<Action> {
    let eng = crate::ui::eng_look(look);
    let (item, is_row) = match target {
        Target::Row(item) => ((*item).clone(), true),
        Target::Empty(root) => (
            Item {
                path: (*root).to_path_buf(),
                is_dir: true,
            },
            false,
        ),
    };
    let mut chosen = None;
    menu::popup(egui::Popup::context_menu(response), &eng).show(|ui| {
        let row = |ui: &mut egui::Ui, label: &str, icon: &str, enabled: bool, danger: bool| {
            let mut entry = menu::Item::new(label).icon(icon).enabled(enabled);
            if danger {
                entry = entry.danger();
            }
            let clicked = menu::item(ui, &eng, &entry).clicked();
            if clicked {
                ui.close();
            }
            clicked
        };
        if is_row && !item.is_dir && row(ui, tr("Open"), "file-text", true, false) {
            chosen = Some(Action::Open(item.path.clone()));
        }
        if is_row && !item.is_dir {
            menu::separator(ui, &eng);
        }
        if row(ui, tr("New file…"), "plus", true, false) {
            chosen = Some(Action::NewFile(item.clone()));
        }
        if row(ui, tr("New folder…"), "folder-plus", true, false) {
            chosen = Some(Action::NewFolder(item.clone()));
        }
        menu::separator(ui, &eng);
        if is_row && row(ui, tr("Cut"), "cut", true, false) {
            chosen = Some(Action::Cut(item.clone()));
        }
        if is_row && row(ui, tr("Copy"), "copy", true, false) {
            chosen = Some(Action::Copy(item.clone()));
        }
        if row(ui, tr("Paste"), "paste", can_paste, false) {
            chosen = Some(Action::Paste(item.clone()));
        }
        if is_row && row(ui, tr("Duplicate"), "layers", true, false) {
            chosen = Some(Action::Duplicate(item.clone()));
        }
        menu::separator(ui, &eng);
        if is_row && row(ui, tr("Copy path"), "link", true, false) {
            chosen = Some(Action::CopyPath(item.path.clone()));
        }
        if is_row && row(ui, tr("Copy relative path"), "link", true, false) {
            chosen = Some(Action::CopyRelativePath(item.path.clone()));
        }
        if row(ui, tr("Show in file manager"), "external-link", true, false) {
            chosen = Some(Action::Reveal(item.clone()));
        }
        if is_row {
            menu::separator(ui, &eng);
            if row(ui, tr("Rename…"), "pencil", true, false) {
                chosen = Some(Action::Rename(item.clone()));
            }
            if row(ui, tr("Delete"), "delete", true, true) {
                chosen = Some(Action::Delete(item.clone()));
            }
        }
        menu::separator(ui, &eng);
        if row(ui, tr("Analyze quality"), "shield-check", true, false) {
            chosen = Some(Action::Analyze(is_row.then(|| item.path.clone())));
        }
    });
    chosen
}

/// Do what the menu chose.
pub fn run(app: &mut App, ctx: &egui::Context, action: Action) {
    let Some(root) = app.project.as_ref().map(|p| p.root.clone()) else {
        return;
    };
    match action {
        Action::Open(path) => {
            app.open_path(&path, None, true);
        }
        Action::NewFile(item) => ask_name(app, Kind::NewFile, item.dir(), String::new()),
        Action::NewFolder(item) => ask_name(app, Kind::NewFolder, item.dir(), String::new()),
        Action::Rename(item) => {
            let name = item.name();
            ask_name(app, Kind::Rename, item.path, name);
        }
        Action::Cut(item) => app.file_clip = Some(Clip { item, cut: true }),
        Action::Copy(item) => app.file_clip = Some(Clip { item, cut: false }),
        Action::Paste(target) => {
            if let Some(clip) = app.file_clip.clone() {
                let dir = target.dir();
                spawn(
                    app,
                    if clip.cut {
                        Job::Move(clip.item.path, dir)
                    } else {
                        Job::Copy(clip.item.path, dir)
                    },
                );
            }
        }
        Action::Duplicate(item) => spawn(app, Job::Duplicate(item.path)),
        Action::CopyPath(path) => ctx.copy_text(path.display().to_string()),
        Action::CopyRelativePath(path) => ctx.copy_text(
            path.strip_prefix(&root)
                .unwrap_or(&path)
                .display()
                .to_string(),
        ),
        Action::Reveal(item) => {
            let dir = if item.is_dir { item.path } else { item.dir() };
            ctx.open_url(egui::OpenUrl::new_tab(format!(
                "file://{}",
                dir.display().to_string().replace(' ', "%20")
            )));
        }
        Action::Delete(item) => {
            app.overlay = Overlay::Delete(DeleteAsk {
                path: item.path,
                is_dir: item.is_dir,
            });
        }
        Action::DropOn { item, dir, copy } => {
            if can_drop(&item, &dir) {
                spawn(
                    app,
                    if copy {
                        Job::Copy(item.path, dir)
                    } else {
                        Job::Move(item.path, dir)
                    },
                );
            }
        }
        Action::Analyze(path) => {
            let scope = path.map(|p| p.strip_prefix(&root).map_or(p.clone(), Path::to_path_buf));
            app.run_quality_scoped(scope.filter(|s| !s.as_os_str().is_empty()));
        }
    }
}

// --- Dragging ---------------------------------------------------------------------------------

/// Whether `item` may be dropped into `dir`: not into itself or anything below itself, and not
/// into the folder it is already in.
pub fn can_drop(item: &Item, dir: &Path) -> bool {
    dir != item.path
        && !(item.is_dir && dir.starts_with(&item.path))
        && item.path.parent() != Some(dir)
}

/// Where the explorer was drawn on the last frame, so a drop that arrives from another program
/// (which only carries a position) can tell which folder it landed on.
#[derive(Default)]
pub struct DropZones {
    /// The whole list of rows and the empty space under it.
    pub area: Option<Rect>,
    /// Each visible row with the folder a drop on it goes into: the folder itself, or the one a
    /// file is in.
    pub rows: Vec<(Rect, PathBuf)>,
}

impl DropZones {
    /// The folder a drop at `pos` goes into, or `None` when `pos` is outside the explorer.
    pub fn target(&self, pos: Pos2, root: &Path) -> Option<PathBuf> {
        if !self.area?.contains(pos) {
            return None;
        }
        Some(
            self.rows
                .iter()
                .find(|(rect, _)| rect.contains(pos))
                .map_or_else(|| root.to_path_buf(), |(_, dir)| dir.clone()),
        )
    }
}

/// Copy what other programs dropped on the explorer into `dir`.
pub fn import(app: &App, paths: Vec<PathBuf>, dir: PathBuf) {
    if !paths.is_empty() {
        spawn(app, Job::Import(paths, dir));
    }
}

/// F2 renames and Delete deletes what is selected in the explorer, once the person has clicked
/// in it (and until they click somewhere else).
pub fn keys(app: &mut App, ctx: &egui::Context) {
    if !app.explorer_focus
        || app.panel != crate::app::Panel::Explorer
        || !matches!(app.overlay, Overlay::None)
    {
        return;
    }
    let Some(path) = app
        .project
        .as_ref()
        .and_then(|p| p.explorer.selected.clone())
    else {
        return;
    };
    let rename = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F2));
    let delete = ctx.input_mut(|i| {
        i.consume_key(Modifiers::NONE, Key::Delete)
            || i.consume_key(Modifiers::COMMAND, Key::Backspace)
    });
    if !rename && !delete {
        return;
    }
    let item = Item {
        is_dir: path.is_dir(),
        path,
    };
    run(
        app,
        ctx,
        if rename {
            Action::Rename(item)
        } else {
            Action::Delete(item)
        },
    );
}

// --- Asking for a name ------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    NewFile,
    NewFolder,
    Rename,
}

pub struct NameSetup {
    kind: Kind,
    /// The folder to create in, or the file or folder to rename.
    path: PathBuf,
    name: String,
    old: String,
    focus: bool,
    error: Option<&'static str>,
}

fn ask_name(app: &mut App, kind: Kind, path: PathBuf, name: String) {
    app.overlay = Overlay::Name(NameSetup {
        kind,
        path,
        old: name.clone(),
        name,
        focus: true,
        error: None,
    });
}

/// How much of `name` to select when renaming: the name without its extension.
fn stem_chars(name: &str) -> usize {
    let stem = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    stem.chars().count()
}

pub fn name_overlay(
    ctx: &egui::Context,
    app: &mut App,
    look: &Look,
    mut setup: NameSetup,
) -> Shown {
    let (title, button, icon) = match setup.kind {
        Kind::NewFile => (tr("New file"), tr("Create"), "new-file"),
        Kind::NewFolder => (tr("New folder"), tr("Create"), "new-folder"),
        Kind::Rename => (tr("Rename"), tr("Rename"), "rename"),
    };
    let mut closed = false;
    let mut go = false;
    let dismissed = modal(ctx, look, "file-name", 440.0, true, |ui| {
        closed = heading(ui, look, title, icon);
        let response = cr::field_frame(look)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut setup.name)
                        .frame(egui::Frame::NONE)
                        .hint_text(tr("Name"))
                        .align(Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY)
                        .font(FontId::proportional(font_size::LARGE)),
                )
            })
            .inner;
        if response.changed() {
            setup.error = None;
        }
        if setup.focus {
            response.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), response.id) {
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(stem_chars(&setup.name)),
                    )));
                state.store(ui.ctx(), response.id);
            }
            setup.focus = false;
        }
        if let Some(error) = setup.error {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tr(error)).color(color(look.palette.status_danger_fg)));
        }
        ui.add_space(12.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if cr::primary_button(ui, look, button, true).clicked() {
                go = true;
            }
        });
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            go = true;
        }
    });
    if closed || dismissed {
        return (Overlay::None, true);
    }
    if go {
        let name = setup.name.trim().to_owned();
        if fileops::check_name(&name).is_err() {
            setup.error = Some("That name is not valid.");
        } else if setup.kind == Kind::Rename && name == setup.old {
            return (Overlay::None, true);
        } else {
            spawn(
                app,
                match setup.kind {
                    Kind::NewFile => Job::NewFile(setup.path.clone(), name),
                    Kind::NewFolder => Job::NewDir(setup.path.clone(), name),
                    Kind::Rename => Job::Rename(setup.path.clone(), name),
                },
            );
            return (Overlay::None, true);
        }
    }
    (Overlay::Name(setup), false)
}

// --- Asking before deleting -------------------------------------------------------------------

pub struct DeleteAsk {
    path: PathBuf,
    is_dir: bool,
}

pub fn delete_overlay(ctx: &egui::Context, app: &mut App, look: &Look, ask: DeleteAsk) -> Shown {
    let name = ask
        .path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let mut go = false;
    let mut cancel = false;
    let dismissed = modal(ctx, look, "file-delete", 460.0, false, |ui| {
        ui.label(
            egui::RichText::new(trf("Delete {}?", &[&name]))
                .strong()
                .size(font_size::TITLE)
                .color(color(look.palette.text_primary)),
        );
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(if ask.is_dir {
                tr("The folder and everything in it are removed from the disk for good. This cannot be undone.")
            } else {
                tr("The file is removed from the disk for good. This cannot be undone.")
            })
            .color(color(look.palette.text_secondary)),
        );
        ui.add_space(14.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if cr::primary_button(ui, look, tr("Delete"), true).clicked() {
                go = true;
            }
            if cr::secondary_button(ui, look, tr("Cancel"), true).clicked() {
                cancel = true;
            }
        });
    });
    if dismissed || cancel {
        return (Overlay::None, true);
    }
    if go {
        if let Some(root) = app.project.as_ref().map(|p| p.root.clone()) {
            spawn(app, Job::Delete(ask.path, root));
        }
        return (Overlay::None, true);
    }
    (Overlay::Delete(ask), false)
}

// --- The work, off the window thread ----------------------------------------------------------

enum Job {
    NewFile(PathBuf, String),
    NewDir(PathBuf, String),
    Rename(PathBuf, String),
    Copy(PathBuf, PathBuf),
    Move(PathBuf, PathBuf),
    Duplicate(PathBuf),
    Delete(PathBuf, PathBuf),
    Import(Vec<PathBuf>, PathBuf),
}

/// What changed on disk.
pub enum Change {
    Created {
        path: PathBuf,
        is_dir: bool,
    },
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    Copied {
        to: PathBuf,
    },
    Deleted {
        path: PathBuf,
    },
    /// Things from other programs copied in: where the last one went, and why one failed.
    Imported {
        to: Option<PathBuf>,
        failed: Option<String>,
    },
}

/// What the worker brings back: the change, or why it did not happen.
pub struct Done(Result<Change, (io::ErrorKind, String)>);

fn perform(job: Job) -> io::Result<Change> {
    Ok(match job {
        Job::NewFile(dir, name) => Change::Created {
            path: fileops::create_file(&dir, &name)?,
            is_dir: false,
        },
        Job::NewDir(dir, name) => Change::Created {
            path: fileops::create_dir(&dir, &name)?,
            is_dir: true,
        },
        Job::Rename(path, name) => Change::Moved {
            to: fileops::rename(&path, &name)?,
            from: path,
        },
        Job::Move(path, dir) => Change::Moved {
            to: fileops::move_into(&path, &dir)?,
            from: path,
        },
        Job::Copy(path, dir) => Change::Copied {
            to: fileops::copy_into(&path, &dir)?,
        },
        Job::Duplicate(path) => Change::Copied {
            to: fileops::duplicate(&path)?,
        },
        Job::Delete(path, root) => {
            fileops::delete(&path, &root)?;
            Change::Deleted { path }
        }
        Job::Import(paths, dir) => {
            let mut to = None;
            let mut failed = None;
            for path in &paths {
                match fileops::copy_into(path, &dir) {
                    Ok(copy) => to = Some(copy),
                    Err(e) => {
                        failed.get_or_insert_with(|| e.to_string());
                    }
                }
            }
            Change::Imported { to, failed }
        }
    })
}

fn spawn(app: &App, job: Job) {
    let tx = app.sender();
    let repaint = app.egui_ctx().clone();
    let _ = std::thread::Builder::new()
        .name("codigo-files".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| perform(job)))
                .unwrap_or_else(|_| Err(io::Error::other("the operation failed")));
            let _ = tx.send(Msg::FileOp(Done(
                result.map_err(|e| (e.kind(), e.to_string())),
            )));
            repaint.request_repaint();
        });
}

/// The worker finished: tell the tree and the open tabs, or say why not.
pub fn on_done(app: &mut App, done: Done) {
    let change = match done.0 {
        Ok(change) => change,
        Err((io::ErrorKind::AlreadyExists, _)) => {
            app.toast(tr("Something with that name already exists here."));
            return;
        }
        Err((io::ErrorKind::InvalidInput, _)) => {
            app.toast(tr("That name is not valid."));
            return;
        }
        Err((_, why)) => {
            app.toast(trf("That did not work: {}", &[&why]));
            return;
        }
    };
    let focus = match &change {
        Change::Created { path, is_dir } => {
            if !*is_dir {
                app.open_path(path, None, true);
            }
            Some(path.clone())
        }
        Change::Copied { to } => Some(to.clone()),
        Change::Imported { to, failed } => {
            if let Some(why) = failed {
                app.toast(trf("That did not work: {}", &[why]));
            }
            to.clone()
        }
        Change::Moved { from, to } => {
            follow_move(app, from, to);
            if app
                .file_clip
                .as_ref()
                .is_some_and(|c| c.cut && c.item.path == *from)
            {
                app.file_clip = None;
            }
            Some(to.clone())
        }
        Change::Deleted { path } => {
            forget(app, path);
            None
        }
    };
    if let Some(project) = app.project.as_mut() {
        project.explorer.refresh();
        if let Some(path) = focus {
            project.explorer.reveal(&path);
        }
    }
    app.refresh_git();
    app.list_files();
}

/// Open tabs of what moved follow it, keeping their unsaved edits.
fn follow_move(app: &mut App, from: &Path, to: &Path) {
    if let Some(project) = app.project.as_mut() {
        project.explorer.renamed(from, to);
    }
    let mut moved = Vec::new();
    for tab in &mut app.tabs {
        let Some(old) = tab.doc.path().map(Path::to_path_buf) else {
            continue;
        };
        if let Ok(rest) = old.strip_prefix(from) {
            let new = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            tab.doc.moved_to(&new);
            moved.push(old);
        }
    }
    for old in moved {
        app.lsp.closed(&old);
    }
    app.session_dirty = true;
}

/// Tabs of what was deleted close, unless they hold edits that are not saved: those stay, so
/// nothing typed is lost.
fn forget(app: &mut App, path: &Path) {
    let gone: Vec<usize> = app
        .tabs
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.doc.is_dirty() && t.doc.path().is_some_and(|p| p.starts_with(path)))
        .map(|(i, _)| i)
        .collect();
    for i in gone.into_iter().rev() {
        app.close_tab_now(i);
    }
    if let Some(project) = app.project.as_mut() {
        if project
            .explorer
            .selected
            .as_ref()
            .is_some_and(|s| s.starts_with(path))
        {
            project.explorer.selected = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, is_dir: bool) -> Item {
        Item {
            path: PathBuf::from(path),
            is_dir,
        }
    }

    #[test]
    fn a_row_cannot_be_dropped_into_itself_below_itself_or_where_it_is() {
        let folder = item("/p/src", true);
        assert!(!can_drop(&folder, Path::new("/p/src")), "into itself");
        assert!(!can_drop(&folder, Path::new("/p/src/deep")), "below itself");
        assert!(!can_drop(&folder, Path::new("/p")), "where it already is");
        assert!(can_drop(&folder, Path::new("/p/docs")));
        // A file is not a folder: a folder with a similar name is a different place.
        let file = item("/p/src/a.rs", false);
        assert!(!can_drop(&file, Path::new("/p/src")));
        assert!(can_drop(&file, Path::new("/p")));
        assert!(can_drop(&item("/p/src2", true), Path::new("/p/src")));
    }

    #[test]
    fn a_drop_from_another_program_goes_to_the_row_under_the_pointer() {
        let zones = DropZones {
            area: Some(Rect::from_min_size(
                Pos2::new(0.0, 0.0),
                egui::vec2(200.0, 400.0),
            )),
            rows: vec![
                (
                    Rect::from_min_size(Pos2::new(0.0, 0.0), egui::vec2(200.0, 24.0)),
                    PathBuf::from("/p/src"),
                ),
                (
                    Rect::from_min_size(Pos2::new(0.0, 24.0), egui::vec2(200.0, 24.0)),
                    PathBuf::from("/p"),
                ),
            ],
        };
        let root = Path::new("/p");
        assert_eq!(
            zones.target(Pos2::new(10.0, 10.0), root),
            Some(PathBuf::from("/p/src"))
        );
        assert_eq!(
            zones.target(Pos2::new(10.0, 300.0), root),
            Some(PathBuf::from("/p")),
            "the empty space is the project folder"
        );
        assert_eq!(zones.target(Pos2::new(500.0, 10.0), root), None, "outside");
        assert_eq!(DropZones::default().target(Pos2::ZERO, root), None);
    }

    #[test]
    fn importing_copies_what_it_can_and_reports_what_it_could_not() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(outside.join("folder")).unwrap();
        std::fs::write(outside.join("a.txt"), "a").unwrap();
        std::fs::write(outside.join("folder").join("b.txt"), "b").unwrap();
        std::fs::write(project.join("a.txt"), "mine").unwrap();

        let change = perform(Job::Import(
            vec![
                outside.join("a.txt"),
                outside.join("folder"),
                outside.join("missing.txt"),
            ],
            project.clone(),
        ))
        .unwrap();
        let Change::Imported { to, failed } = change else {
            panic!("an import reports an import");
        };
        assert!(failed.is_some(), "the missing file is reported");
        assert!(to.is_some());
        assert_eq!(
            std::fs::read_to_string(project.join("a.txt")).unwrap(),
            "mine",
            "what was there is never overwritten"
        );
        assert_eq!(
            std::fs::read_to_string(project.join("a copy.txt")).unwrap(),
            "a"
        );
        assert_eq!(
            std::fs::read_to_string(project.join("folder").join("b.txt")).unwrap(),
            "b"
        );
    }

    #[test]
    fn dragging_a_row_onto_a_folder_moves_it_there() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let sub = dir.path().join("sub");
        std::fs::write(&a, "a").unwrap();
        std::fs::create_dir(&sub).unwrap();
        let Change::Moved { from, to } = perform(Job::Move(a.clone(), sub.clone())).unwrap() else {
            panic!("a move reports a move");
        };
        assert_eq!(from, a);
        assert_eq!(to, sub.join("a.txt"));
        assert!(!a.exists() && to.exists());
    }

    #[test]
    fn renaming_selects_the_name_without_its_extension() {
        assert_eq!(stem_chars("main.rs"), 4);
        assert_eq!(stem_chars("archive.tar.gz"), 11);
        assert_eq!(stem_chars(".gitignore"), 10);
        assert_eq!(stem_chars("README"), 6);
        assert_eq!(stem_chars("café.md"), 4);
    }

    #[test]
    fn things_made_here_go_in_the_folder_or_beside_the_file() {
        let folder = Item {
            path: PathBuf::from("/p/src"),
            is_dir: true,
        };
        let file = Item {
            path: PathBuf::from("/p/src/a.rs"),
            is_dir: false,
        };
        assert_eq!(folder.dir(), PathBuf::from("/p/src"));
        assert_eq!(file.dir(), PathBuf::from("/p/src"));
        assert_eq!(file.name(), "a.rs");
    }

    #[test]
    fn a_job_reports_what_changed_and_never_replaces_a_file() {
        let d = tempfile::tempdir().expect("tempdir");
        let made = perform(Job::NewFile(d.path().to_path_buf(), "a.txt".into())).expect("create");
        let Change::Created { path, is_dir } = made else {
            panic!("expected a creation");
        };
        assert!(!is_dir && path.exists());
        let again = perform(Job::NewFile(d.path().to_path_buf(), "a.txt".into()));
        assert_eq!(
            again.err().map(|e| e.kind()),
            Some(io::ErrorKind::AlreadyExists)
        );
        let Ok(Change::Moved { from, to }) = perform(Job::Rename(path.clone(), "b.txt".into()))
        else {
            panic!("expected a move");
        };
        assert_eq!((from, to.exists()), (path, true));
    }
}
