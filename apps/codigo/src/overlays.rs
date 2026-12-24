// SPDX-License-Identifier: MIT OR Apache-2.0
//! Everything that opens over the editor: the command palette, Go to file, Go to line, the
//! language picker, Preferences, Keyboard shortcuts, About and the confirmations.

use codigo_engine::{Category, Cmd};
use codigo_workspace::{rank, Ranked};
use egui::text::LayoutJob;
use egui::{
    vec2, Align, Align2, Color32, FontId, Id, Key, Layout, RichText, Sense, TextFormat, Ui,
};
use nodalia_theme::about::{self, Info, Link};
use nodalia_theme::creator::{self as cr, layout, Look};
use nodalia_theme::font_size;
use nodalia_theme::for_egui::color;

use crate::app::App;
use crate::i18n::{tr, trf};

#[derive(Default)]
pub struct Picker {
    pub query: String,
    pub sel: usize,
    /// The query the cached ranking was made for, and the ranking.
    ranked_for: Option<String>,
    ranked: Vec<Ranked>,
    first: bool,
}

pub enum Confirm {
    /// Close these tabs; some have unsaved edits.
    Close(Vec<usize>),
    Quit,
    /// The file changed on disk while it had unsaved edits.
    Conflict(usize),
}

pub enum Overlay {
    None,
    Palette(Picker),
    QuickOpen(Picker),
    GoToLine(String),
    Language(Picker),
    Recent(Picker),
    /// Pick an encoding to reopen the file with (`false`) or to save it in (`true`).
    Encoding(Picker, bool),
    Preferences(Box<crate::prefs_ui::PrefsState>),
    NewApp(crate::nodalia_ui::NewApp),
    Shortcuts(String),
    About,
    Confirm(Confirm),
    RunSetup(crate::setup_ui::RunSetup),
    DebugSetup(crate::setup_ui::DebugSetup),
    Diff(crate::vcs_ui::DiffView),
    Branch(crate::vcs_ui::BranchSetup),
    Clone(crate::github_ui::CloneSetup),
    NewPull(crate::github_ui::PullSetup),
    AiSettings(crate::ai_ui::AiSettings),
    AiEdit(crate::ai_ui::EditSetup),
    Item(Box<crate::github_ui::ItemView>),
    GlItem(Box<crate::gitlab_ui::ItemView>),
    GlNewMr(crate::gitlab_ui::MrSetup),
    Rename(crate::lsp_ui::RenameSetup),
    /// A name for a new file or folder, or the new name of one in the tree.
    Name(crate::file_ui::NameSetup),
    /// Ask before deleting a file or folder of the tree.
    Delete(crate::file_ui::DeleteAsk),
    Breakpoint(crate::debug_ui::BpSetup),
    References(crate::lsp_ui::RefsView),
    Actions(crate::lsp_ui::ActionsView),
    Symbols(SymbolsView),
    Conflicts(crate::conflict_ui::ConflictView),
    /// A path to type, when no file chooser can open.
    Path(crate::dialogs::PathPrompt),
}

/// The outline of the open file, to jump to one of its parts.
pub struct SymbolsView {
    picker: Picker,
    path: std::path::PathBuf,
    symbols: Vec<codigo_engine::Symbol>,
}

impl Overlay {
    pub fn symbols(path: std::path::PathBuf, symbols: Vec<codigo_engine::Symbol>) -> Overlay {
        Overlay::Symbols(SymbolsView {
            picker: Picker {
                first: true,
                ..Picker::default()
            },
            path,
            symbols,
        })
    }
    pub fn palette() -> Overlay {
        Overlay::Palette(Picker {
            first: true,
            ..Picker::default()
        })
    }
    pub fn quick_open() -> Overlay {
        Overlay::QuickOpen(Picker {
            first: true,
            ..Picker::default()
        })
    }
    pub fn language() -> Overlay {
        Overlay::Language(Picker {
            first: true,
            ..Picker::default()
        })
    }
    pub fn recent() -> Overlay {
        Overlay::Recent(Picker {
            first: true,
            ..Picker::default()
        })
    }
    pub fn encoding(save: bool) -> Overlay {
        Overlay::Encoding(
            Picker {
                first: true,
                ..Picker::default()
            },
            save,
        )
    }
    pub fn go_to_line() -> Overlay {
        Overlay::GoToLine(String::new())
    }
}

/// A line of text with the characters at `positions` drawn in the accent colour.
fn highlighted(look: &Look, text: &str, positions: &[usize], size: f32) -> LayoutJob {
    let p = &look.palette;
    let mut job = LayoutJob::default();
    for (i, c) in text.chars().enumerate() {
        let hit = positions.contains(&i);
        job.append(
            &c.to_string(),
            0.0,
            TextFormat {
                font_id: FontId::proportional(size),
                color: if hit {
                    color(p.accent_text)
                } else {
                    color(p.text_primary)
                },
                underline: if hit {
                    egui::Stroke::new(1.0, color(p.accent_text))
                } else {
                    egui::Stroke::NONE
                },
                ..TextFormat::default()
            },
        );
    }
    job
}

struct Item {
    label: String,
    hint: String,
    positions: Vec<usize>,
}

/// A result list under a field. Returns the chosen index when one is picked.
fn picker_ui(
    ui: &mut Ui,
    look: &Look,
    picker: &mut Picker,
    hint: &str,
    items: &[Item],
    empty: &str,
) -> Option<usize> {
    let p = &look.palette;
    let mut choice = None;
    let response = cr::field_frame(look)
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut picker.query)
                    .frame(egui::Frame::NONE)
                    .hint_text(hint)
                    .align(Align2::LEFT_CENTER)
                    .desired_width(f32::INFINITY)
                    .font(FontId::proportional(font_size::LARGE)),
            )
        })
        .inner;
    if picker.first {
        response.request_focus();
        picker.first = false;
    }
    if response.changed() {
        picker.sel = 0;
    }
    let (down, up, enter) = ui.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
            i.consume_key(egui::Modifiers::NONE, Key::Enter),
        )
    });
    // Enter takes the keyboard away from a text field. With nothing to choose the picker stays
    // open, so the field takes it back.
    if enter && items.is_empty() {
        response.request_focus();
    }
    if down && !items.is_empty() {
        picker.sel = (picker.sel + 1) % items.len();
    }
    if up && !items.is_empty() {
        picker.sel = (picker.sel + items.len() - 1) % items.len();
    }
    picker.sel = picker.sel.min(items.len().saturating_sub(1));
    if enter && !items.is_empty() {
        choice = Some(picker.sel);
    }
    ui.add_space(8.0);
    if items.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new(empty).color(color(p.text_tertiary)));
        ui.add_space(6.0);
        return choice;
    }
    let row_h = 30.0;
    egui::ScrollArea::vertical()
        .id_salt("picker-list")
        .max_height(row_h * 11.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_h, items.len(), |ui, range| {
            for i in range {
                let Some(item) = items.get(i) else { continue };
                let (rect, r) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click());
                let selected = i == picker.sel;
                if selected || r.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        egui::CornerRadius::same(layout::CONTROL_RADIUS),
                        if selected {
                            color(p.accent_subtle)
                        } else {
                            color(p.control_bg_hover)
                        },
                    );
                }
                let galley = ui.painter().layout_job(highlighted(
                    look,
                    &item.label,
                    &item.positions,
                    font_size::BODY,
                ));
                let hint_galley = ui.painter().layout_no_wrap(
                    item.hint.clone(),
                    FontId::proportional(font_size::SMALL),
                    color(p.text_tertiary),
                );
                let hint_w = hint_galley.size().x;
                ui.painter().galley(
                    egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
                    galley,
                    Color32::WHITE,
                );
                ui.painter().galley(
                    egui::pos2(
                        rect.right() - 10.0 - hint_w,
                        rect.center().y - hint_galley.size().y / 2.0,
                    ),
                    hint_galley,
                    Color32::WHITE,
                );
                if r.clicked() {
                    choice = Some(i);
                }
                if selected && (down || up) {
                    r.scroll_to_me(None);
                }
            }
        });
    choice
}

pub(crate) fn modal(
    ctx: &egui::Context,
    look: &Look,
    id: &'static str,
    width: f32,
    top: bool,
    add: impl FnOnce(&mut Ui),
) -> bool {
    let p = &look.palette;
    let frame = cr::island(look)
        .inner_margin(16)
        .stroke(egui::Stroke::new(1.0, color(p.border_subtle)));
    let mut modal = egui::Modal::new(Id::unique(id)).frame(frame);
    if top {
        modal = modal.area(
            egui::Area::new(Id::unique(id))
                .kind(egui::UiKind::Modal)
                .anchor(Align2::CENTER_TOP, vec2(0.0, 84.0))
                .order(egui::Order::Foreground),
        );
    }
    let response = modal.show(ctx, |ui| {
        ui.set_width(width.min(ctx.content_rect().width() - 40.0));
        add(ui);
    });
    response.should_close()
}

pub fn show(ctx: &egui::Context, app: &mut App, look: &Look) {
    let overlay = std::mem::replace(&mut app.overlay, Overlay::None);
    let (next, close) = match overlay {
        Overlay::None => return,
        Overlay::Palette(picker) => palette(ctx, app, look, picker),
        Overlay::QuickOpen(picker) => quick_open(ctx, app, look, picker),
        Overlay::GoToLine(text) => go_to_line(ctx, app, look, text),
        Overlay::Language(picker) => language(ctx, app, look, picker),
        Overlay::Recent(picker) => recent(ctx, app, look, picker),
        Overlay::Encoding(picker, save) => encoding(ctx, app, look, picker, save),
        Overlay::Preferences(st) => crate::prefs_ui::overlay(ctx, app, look, st),
        Overlay::NewApp(state) => crate::nodalia_ui::new_app(ctx, app, look, state),
        Overlay::Shortcuts(filter) => shortcuts(ctx, look, filter),
        Overlay::About => about_window(ctx, look),
        Overlay::Confirm(c) => confirm(ctx, app, look, c),
        Overlay::RunSetup(s) => crate::setup_ui::run_setup(ctx, app, look, s),
        Overlay::DebugSetup(s) => crate::setup_ui::debug_setup(ctx, app, look, s),
        Overlay::Diff(v) => crate::vcs_ui::diff_overlay(ctx, app, look, v),
        Overlay::Branch(s) => crate::vcs_ui::branch_overlay(ctx, app, look, s),
        Overlay::Clone(s) => crate::github_ui::clone_overlay(ctx, app, look, s),
        Overlay::NewPull(s) => crate::github_ui::pull_overlay(ctx, app, look, s),
        Overlay::AiSettings(s) => crate::ai_ui::settings_overlay(ctx, app, look, s),
        Overlay::AiEdit(s) => crate::ai_ui::edit_overlay(ctx, app, look, s),
        Overlay::Item(v) => crate::github_ui::item_overlay(ctx, app, look, v),
        Overlay::GlItem(v) => crate::gitlab_ui::item_overlay(ctx, app, look, v),
        Overlay::GlNewMr(s) => crate::gitlab_ui::mr_overlay(ctx, app, look, s),
        Overlay::Rename(s) => crate::lsp_ui::rename_overlay(ctx, app, look, s),
        Overlay::Name(s) => crate::file_ui::name_overlay(ctx, app, look, s),
        Overlay::Delete(s) => crate::file_ui::delete_overlay(ctx, app, look, s),
        Overlay::Breakpoint(s) => crate::debug_ui::bp_overlay(ctx, app, look, s),
        Overlay::References(v) => crate::lsp_ui::references_overlay(ctx, app, look, v),
        Overlay::Actions(v) => crate::lsp_ui::actions_overlay(ctx, app, look, v),
        Overlay::Symbols(v) => symbols_overlay(ctx, app, look, v),
        Overlay::Conflicts(v) => crate::conflict_ui::overlay(ctx, app, look, v),
        Overlay::Path(p) => crate::dialogs::overlay(ctx, app, look, p),
    };
    // A command run from inside an overlay may have opened another one: keep that.
    if matches!(app.overlay, Overlay::None) && !close {
        app.overlay = next;
    }
}

pub(crate) type Shown = (Overlay, bool);

fn palette(ctx: &egui::Context, app: &mut App, look: &Look, mut picker: Picker) -> Shown {
    let mac = cfg!(target_os = "macos");
    let all: Vec<Cmd> = Cmd::ALL.to_vec();
    let labels: Vec<&'static str> = all.iter().map(|c| tr(c.label())).collect();
    if picker.ranked_for.as_deref() != Some(picker.query.as_str()) {
        picker.ranked = rank(&picker.query, &labels, |l| l, 60);
        picker.ranked_for = Some(picker.query.clone());
    }
    let items: Vec<Item> = picker
        .ranked
        .iter()
        .filter_map(|r| {
            let cmd = all.get(r.index)?;
            Some(Item {
                label: (*labels.get(r.index)?).to_owned(),
                hint: cmd
                    .shortcut()
                    .map_or_else(|| tr(cmd.category().label()).to_owned(), |s| s.label(mac)),
                positions: r.positions.clone(),
            })
        })
        .collect();
    let mut chosen = None;
    let closed = modal(ctx, look, "palette", 600.0, true, |ui| {
        chosen = picker_ui(
            ui,
            look,
            &mut picker,
            tr("Type a command…"),
            &items,
            tr("No command matches."),
        );
    });
    if closed {
        return (Overlay::None, true);
    }
    if let Some(i) = chosen {
        if let Some(cmd) = picker.ranked.get(i).and_then(|r| all.get(r.index)).copied() {
            app.run(ctx, cmd);
            return (Overlay::None, true);
        }
    }
    (Overlay::Palette(picker), false)
}

fn quick_open(ctx: &egui::Context, app: &mut App, look: &Look, mut picker: Picker) -> Shown {
    let Some(project) = app.project.as_ref().map(|p| p.root.clone()) else {
        return (Overlay::None, true);
    };
    let files = app.files.as_ref().map(|(_, f)| f.clone());
    let stamp = format!("{}:{}", files.as_ref().map_or(0, |f| f.len()), picker.query);
    if picker.ranked_for.as_deref() != Some(stamp.as_str()) {
        picker.ranked = match &files {
            Some(f) => rank(&picker.query, f, |s| s.as_str(), 60),
            None => Vec::new(),
        };
        picker.ranked_for = Some(stamp);
    }
    let items: Vec<Item> = picker
        .ranked
        .iter()
        .filter_map(|r| {
            let path = files.as_ref()?.get(r.index)?;
            let (dir, name) = match path.rsplit_once('/') {
                Some((d, n)) => (d.to_owned(), n.to_owned()),
                None => (String::new(), path.clone()),
            };
            // Highlight positions are into the whole path; show the name and the folder.
            let offset = path.chars().count() - name.chars().count();
            let positions: Vec<usize> = r
                .positions
                .iter()
                .filter_map(|p| p.checked_sub(offset))
                .collect();
            Some(Item {
                label: name,
                hint: dir,
                positions,
            })
        })
        .collect();
    let mut chosen = None;
    let loading = files.is_none();
    let closed = modal(ctx, look, "quick-open", 620.0, true, |ui| {
        chosen = picker_ui(
            ui,
            look,
            &mut picker,
            tr("Go to file…"),
            &items,
            if loading {
                tr("Reading the project…")
            } else {
                tr("No file matches.")
            },
        );
    });
    if closed {
        return (Overlay::None, true);
    }
    if let Some(i) = chosen {
        if let Some(rel) = picker
            .ranked
            .get(i)
            .and_then(|r| files.as_ref()?.get(r.index))
        {
            app.open_path(&project.join(rel), None, true);
            return (Overlay::None, true);
        }
    }
    (Overlay::QuickOpen(picker), false)
}

/// What a language server's symbol kind number is called, in the person's language.
fn symbol_kind(kind: u32) -> &'static str {
    match kind {
        2 => tr("module"),
        3 => tr("namespace"),
        5 => tr("class"),
        6 => tr("method"),
        7 => tr("property"),
        8 => tr("field"),
        9 => tr("constructor"),
        10 => tr("enum"),
        11 => tr("interface"),
        12 => tr("function"),
        13 => tr("variable"),
        14 => tr("constant"),
        22 => tr("enum member"),
        23 => tr("struct"),
        24 => tr("event"),
        26 => tr("type parameter"),
        _ => "",
    }
}

fn symbols_overlay(
    ctx: &egui::Context,
    app: &mut App,
    look: &Look,
    mut view: SymbolsView,
) -> Shown {
    let picker = &mut view.picker;
    let stamp = picker.query.clone();
    if picker.ranked_for.as_deref() != Some(stamp.as_str()) {
        picker.ranked = rank(&picker.query, &view.symbols, |s| s.name.as_str(), 300);
        picker.ranked_for = Some(stamp);
    }
    let items: Vec<Item> = picker
        .ranked
        .iter()
        .filter_map(|r| {
            let symbol = view.symbols.get(r.index)?;
            // Nested symbols are indented while nothing is typed; a search shows a flat list.
            let indent = if picker.query.is_empty() {
                "  ".repeat(symbol.depth.min(6))
            } else {
                String::new()
            };
            let shift = indent.chars().count();
            let mut hint = symbol_kind(symbol.kind).to_owned();
            if let Some(detail) = &symbol.detail {
                let detail: String = detail.chars().take(40).collect();
                if hint.is_empty() {
                    hint = detail;
                } else {
                    hint = format!("{hint} · {detail}");
                }
            }
            Some(Item {
                label: format!("{indent}{}", symbol.name),
                hint,
                positions: r.positions.iter().map(|p| p + shift).collect(),
            })
        })
        .collect();
    let mut chosen = None;
    let closed = modal(ctx, look, "symbols", 620.0, true, |ui| {
        chosen = picker_ui(
            ui,
            look,
            picker,
            tr("Go to symbol in file…"),
            &items,
            tr("No symbol matches."),
        );
    });
    if closed {
        return (Overlay::None, true);
    }
    let target = chosen
        .and_then(|i| picker.ranked.get(i))
        .and_then(|r| view.symbols.get(r.index))
        .map(|s| (s.line, s.character));
    if let Some((line, character)) = target {
        crate::lsp_ui::jump(app, &view.path, line as usize, character);
        app.focus_editor = true;
        return (Overlay::None, true);
    }
    (Overlay::Symbols(view), false)
}

fn go_to_line(ctx: &egui::Context, app: &mut App, look: &Look, mut text: String) -> Shown {
    let total = app.active_doc().map_or(0, |d| d.buffer().line_count());
    let mut go = false;
    let closed = modal(ctx, look, "go-to-line", 420.0, true, |ui| {
        let hint = trf("Line number (1–{})", &[&total.to_string()]);
        let response = cr::field_frame(look)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .frame(egui::Frame::NONE)
                        .hint_text(hint)
                        .align(Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY)
                        .font(FontId::proportional(font_size::LARGE)),
                )
            })
            .inner;
        if !response.has_focus() && !response.lost_focus() {
            response.request_focus();
        }
        text.retain(|c| c.is_ascii_digit() || c == ':');
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
            go = true;
        }
    });
    if closed {
        return (Overlay::None, true);
    }
    if go {
        let line: usize = text
            .split(':')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        app.go_to_line(line.saturating_sub(1).min(total.saturating_sub(1)));
        app.focus_editor = true;
        return (Overlay::None, true);
    }
    (Overlay::GoToLine(text), false)
}

fn language(ctx: &egui::Context, app: &mut App, look: &Look, mut picker: Picker) -> Shown {
    let langs = codigo_syntax::languages();
    let names: Vec<&str> = langs.iter().map(|l| l.name).collect();
    if picker.ranked_for.as_deref() != Some(picker.query.as_str()) {
        picker.ranked = rank(&picker.query, &names, |n| n, 40);
        picker.ranked_for = Some(picker.query.clone());
    }
    let items: Vec<Item> = picker
        .ranked
        .iter()
        .filter_map(|r| {
            let l = langs.get(r.index)?;
            Some(Item {
                label: tr(l.name).to_owned(),
                hint: if l.has_grammar() {
                    tr("Highlighting").to_owned()
                } else {
                    String::new()
                },
                positions: r.positions.clone(),
            })
        })
        .collect();
    let mut chosen = None;
    let closed = modal(ctx, look, "language", 480.0, true, |ui| {
        chosen = picker_ui(
            ui,
            look,
            &mut picker,
            tr("Select a language…"),
            &items,
            tr("No language matches."),
        );
    });
    if closed {
        return (Overlay::None, true);
    }
    if let Some(i) = chosen {
        if let Some(def) = picker.ranked.get(i).and_then(|r| langs.get(r.index)) {
            if let Some(tab) = app.tabs.get_mut(app.active) {
                tab.doc.set_language(def);
                tab.view.reveal = true;
            }
            app.focus_editor = true;
            return (Overlay::None, true);
        }
    }
    (Overlay::Language(picker), false)
}

fn recent(ctx: &egui::Context, app: &mut App, look: &Look, mut picker: Picker) -> Shown {
    let folders: Vec<std::path::PathBuf> = app.settings.recent_projects.clone();
    let names: Vec<String> = folders
        .iter()
        .map(|p| {
            p.file_name().map_or_else(
                || p.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            )
        })
        .collect();
    if picker.ranked_for.as_deref() != Some(picker.query.as_str()) {
        picker.ranked = rank(&picker.query, &names, |n| n.as_str(), 40);
        picker.ranked_for = Some(picker.query.clone());
    }
    let items: Vec<Item> = picker
        .ranked
        .iter()
        .filter_map(|r| {
            Some(Item {
                label: names.get(r.index)?.clone(),
                hint: folders.get(r.index)?.display().to_string(),
                positions: r.positions.clone(),
            })
        })
        .collect();
    let mut chosen = None;
    let closed = modal(ctx, look, "recent", 560.0, true, |ui| {
        chosen = picker_ui(
            ui,
            look,
            &mut picker,
            tr("Open a recent folder…"),
            &items,
            tr("No recent folder matches."),
        );
    });
    if closed {
        return (Overlay::None, true);
    }
    if let Some(path) = chosen
        .and_then(|i| picker.ranked.get(i))
        .and_then(|r| folders.get(r.index))
    {
        app.open_project(path.clone(), true);
        return (Overlay::None, true);
    }
    (Overlay::Recent(picker), false)
}

fn encoding(
    ctx: &egui::Context,
    app: &mut App,
    look: &Look,
    mut picker: Picker,
    save: bool,
) -> Shown {
    let current = app.active_doc().map(|d| d.buffer().charset());
    let all = codigo_text::Charset::COMMON;
    let names: Vec<&str> = all.iter().map(|c| c.label()).collect();
    if picker.ranked_for.as_deref() != Some(picker.query.as_str()) {
        picker.ranked = rank(&picker.query, &names, |n| n, 40);
        picker.ranked_for = Some(picker.query.clone());
    }
    let items: Vec<Item> = picker
        .ranked
        .iter()
        .filter_map(|r| {
            let c = all.get(r.index)?;
            Some(Item {
                label: c.label().to_owned(),
                hint: if Some(*c) == current {
                    tr("Current").to_owned()
                } else {
                    String::new()
                },
                positions: r.positions.clone(),
            })
        })
        .collect();
    let mut chosen = None;
    let closed = modal(ctx, look, "encoding", 480.0, true, |ui| {
        chosen = picker_ui(
            ui,
            look,
            &mut picker,
            if save {
                tr("Save with encoding…")
            } else {
                tr("Reopen with encoding…")
            },
            &items,
            tr("No encoding matches."),
        );
    });
    if closed {
        return (Overlay::None, true);
    }
    if let Some(charset) = chosen
        .and_then(|i| picker.ranked.get(i))
        .and_then(|r| all.get(r.index))
    {
        app.use_encoding(*charset, save);
        app.focus_editor = true;
        return (Overlay::None, true);
    }
    (Overlay::Encoding(picker, save), false)
}

pub(crate) fn heading(ui: &mut Ui, look: &Look, title: &str, id: &str) -> bool {
    let h = about::heading(ui, look, title, Id::unique(id).with("close"));
    h.closed
}

fn section(ui: &mut Ui, look: &Look, title: &str) {
    ui.add_space(14.0);
    ui.label(
        RichText::new(title)
            .strong()
            .size(font_size::BODY)
            .color(color(look.palette.text_secondary)),
    );
    ui.add_space(4.0);
}

fn shortcuts(ctx: &egui::Context, look: &Look, mut filter: String) -> Shown {
    let mac = cfg!(target_os = "macos");
    let p = look.palette;
    let mut closed = false;
    let dismissed = modal(ctx, look, "shortcuts", 560.0, false, |ui| {
        closed = heading(ui, look, tr("Keyboard shortcuts"), "keys");
        ui.add_space(8.0);
        cr::field_frame(look)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut filter)
                        .frame(egui::Frame::NONE)
                        .hint_text(tr("Filter commands…"))
                        .align(Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY),
                );
            });
        ui.add_space(8.0);
        let needle = filter.to_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("keys-scroll")
            .max_height((ui.ctx().content_rect().height() - 220.0).max(200.0))
            .show(ui, |ui| {
                for category in [
                    Category::File,
                    Category::Edit,
                    Category::Selection,
                    Category::View,
                    Category::Go,
                    Category::Run,
                    Category::Git,
                    Category::GitHub,
                    Category::GitLab,
                    Category::Nodalia,
                    Category::Help,
                ] {
                    let rows: Vec<&Cmd> = Cmd::ALL
                        .iter()
                        .filter(|c| c.category() == category)
                        .filter(|c| {
                            needle.is_empty() || tr(c.label()).to_lowercase().contains(&needle)
                        })
                        .collect();
                    if rows.is_empty() {
                        continue;
                    }
                    section(ui, look, tr(category.label()));
                    for cmd in rows {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr(cmd.label())).color(color(p.text_primary)));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if let Some(s) = cmd.shortcut() {
                                    ui.label(
                                        RichText::new(s.label(mac))
                                            .monospace()
                                            .color(color(p.text_secondary)),
                                    );
                                }
                            });
                        });
                    }
                }
            });
    });
    if closed || dismissed {
        (Overlay::None, true)
    } else {
        (Overlay::Shortcuts(filter), false)
    }
}

fn about_window(ctx: &egui::Context, look: &Look) -> Shown {
    let version = trf("Version {}", &[env!("CARGO_PKG_VERSION")]);
    let links = [
        Link {
            label: tr("Website"),
            url: "https://getnodalia.com/codigo",
        },
        Link {
            label: tr("Source code"),
            url: "https://github.com/getnodalia/codigo",
        },
        Link {
            label: tr("Report a problem"),
            url: "https://github.com/getnodalia/codigo/issues",
        },
    ];
    let footer = format!(
        "MIT OR Apache-2.0 · © Nodalia · {}",
        tr(crate::icon::CREDIT)
    );
    let info = Info {
        name: crate::app::NAME,
        version: &version,
        tagline: tr("A code editor for any language, with AI built in, native and fast."),
        suite: tr("Part of Nodalia · Engineering"),
        links: &links,
        footer: &footer,
    };
    let mut closed = false;
    let dismissed = modal(ctx, look, "about", about::measures::WIDTH, false, |ui| {
        closed = heading(ui, look, tr("About Código"), "about");
        let page = about::page(ui, look, &info, |ui, rect| {
            let texture = crate::icon::texture(ui.ctx(), rect.width());
            ui.painter().image(
                texture.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        });
        if let Some(i) = page.picked {
            if let Some(link) = links.get(i) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(link.url));
            }
        }
    });
    if closed || dismissed {
        (Overlay::None, true)
    } else {
        (Overlay::About, false)
    }
}

fn confirm(ctx: &egui::Context, app: &mut App, look: &Look, c: Confirm) -> Shown {
    let (title, body, names): (&str, String, Vec<usize>) = match &c {
        Confirm::Close(indices) => {
            let dirty: Vec<usize> = indices
                .iter()
                .copied()
                .filter(|i| app.tabs.get(*i).is_some_and(|t| t.doc.is_dirty()))
                .collect();
            (
                tr("Unsaved changes"),
                tr("These files have changes that are not saved.").to_owned(),
                dirty,
            )
        }
        Confirm::Quit => (
            tr("Unsaved changes"),
            tr("These files have changes that are not saved.").to_owned(),
            app.dirty_tabs(),
        ),
        Confirm::Conflict(i) => (
            tr("The file changed on disk"),
            tr("Another program changed this file while you were editing it.").to_owned(),
            vec![*i],
        ),
    };
    enum Pick {
        Save,
        Discard,
        Cancel,
        None,
    }
    let mut pick = Pick::None;
    let conflict = matches!(c, Confirm::Conflict(_));
    let dismissed = modal(ctx, look, "confirm", 460.0, false, |ui| {
        ui.label(
            RichText::new(title)
                .strong()
                .size(font_size::TITLE)
                .color(color(look.palette.text_primary)),
        );
        ui.add_space(8.0);
        ui.label(RichText::new(body).color(color(look.palette.text_secondary)));
        ui.add_space(8.0);
        for i in &names {
            if let Some(name) = app.tabs.get(*i).and_then(|t| t.doc.file_name()) {
                ui.label(
                    RichText::new(format!("• {name}")).color(color(look.palette.text_primary)),
                );
            } else if app.tabs.get(*i).is_some() {
                ui.label(
                    RichText::new(format!("• {}", tr("Untitled")))
                        .color(color(look.palette.text_primary)),
                );
            }
        }
        ui.add_space(14.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let save_label = if conflict {
                tr("Overwrite")
            } else {
                tr("Save")
            };
            let discard_label = if conflict {
                tr("Reload from disk")
            } else {
                tr("Don't save")
            };
            if cr::primary_button(ui, look, save_label, true).clicked() {
                pick = Pick::Save;
            }
            if cr::secondary_button_min(ui, look, discard_label, true, 110.0).clicked() {
                pick = Pick::Discard;
            }
            if cr::secondary_button(ui, look, tr("Cancel"), true).clicked() {
                pick = Pick::Cancel;
            }
        });
    });
    if dismissed {
        pick = Pick::Cancel;
    }
    match (pick, c) {
        (Pick::None, c) => (Overlay::Confirm(c), false),
        (Pick::Cancel, _) => (Overlay::None, true),
        (Pick::Save, Confirm::Conflict(i)) => {
            if let Some(tab) = app.tabs.get_mut(i) {
                tab.doc.accept_disk_state();
                tab.doc.conflict = false;
            }
            app.save_tab(i);
            (Overlay::None, true)
        }
        (Pick::Discard, Confirm::Conflict(i)) => {
            if let Some(tab) = app.tabs.get_mut(i) {
                let _ = tab.doc.reload();
                tab.doc.conflict = false;
            }
            (Overlay::None, true)
        }
        (Pick::Save, Confirm::Close(indices)) => {
            let ok = names.iter().all(|i| app.save_tab(*i));
            if ok {
                let mut sorted = indices;
                sorted.sort_unstable_by(|a, b| b.cmp(a));
                for i in sorted {
                    app.close_tab_now(i);
                }
            }
            (Overlay::None, true)
        }
        (Pick::Discard, Confirm::Close(indices)) => {
            let mut sorted = indices;
            sorted.sort_unstable_by(|a, b| b.cmp(a));
            for i in sorted {
                app.close_tab_now(i);
            }
            (Overlay::None, true)
        }
        (Pick::Save, Confirm::Quit) => {
            if app.save_all() {
                app.quit_now(ctx);
            }
            (Overlay::None, true)
        }
        (Pick::Discard, Confirm::Quit) => {
            app.quit_now(ctx);
            (Overlay::None, true)
        }
    }
}

#[cfg(test)]
mod picker_tests {
    use super::*;
    use nodalia_theme::{Accent, Mode};

    /// Enter with nothing to choose once left the field without the keyboard, so correcting the
    /// name needed a click first.
    #[test]
    fn enter_with_no_matches_keeps_the_field_ready_to_type() {
        let look = Look::new(Mode::Dark.palette_with(Accent::Codigo));
        let ctx = egui::Context::default();
        let mut picker = Picker {
            first: true,
            ..Picker::default()
        };
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..egui::RawInput::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let choice = picker_ui(ui, &look, &mut picker, "", &[], "nothing");
                assert_eq!(choice, None);
            });
            out.textures_delta.clear();
            picker.query.clone()
        };
        frame(Vec::new());
        assert_eq!(frame(vec![egui::Event::Text("a".into())]), "a");
        frame(vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(frame(vec![egui::Event::Text("b".into())]), "ab");
    }
}
