// SPDX-License-Identifier: MIT OR Apache-2.0
//! The window: top bar, sidebar, editor island and status bar. Everything here only draws and
//! collects what the person did into [`Act`]s; the app carries them out after the frame, so no
//! widget holds a borrow of the state it changes.

use std::path::PathBuf;

use codigo_engine::{Cmd, DocId};
use codigo_text::LineEnding;
use codigo_workspace::{GitInfo, Status};
use egui::{
    pos2, vec2, Align, Color32, CornerRadius, CursorIcon, FontId, Key, Layout, Margin, Rect,
    RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder,
};
use nodalia_theme::creator::{self as cr, layout, Look};
use nodalia_theme::engineering as eng;
use nodalia_theme::for_egui::color;
use nodalia_theme::{font_size, Mode};

use crate::app::{App, Panel};
use crate::i18n::{tr, trf};
use crate::overlays::{Confirm, Overlay};
use crate::widgets::{
    icon, icon_button, icon_button_sized, small_icon_button, toggle_chip, trailing,
};
use crate::{chrome, editor, overlays};

const STATUS_H: f32 = 24.0;
const TAB_H: f32 = 34.0;
const ROW_H: f32 = 24.0;
const MIN_SIDEBAR: f32 = 200.0;
const MAX_SIDEBAR: f32 = 520.0;

/// What the person asked for during a frame.
enum Act {
    Run(Cmd),
    Updates,
    Tab(usize),
    CloseTab(usize),
    Toggle(PathBuf),
    OpenFile(PathBuf),
    ReplaceInProject,
    OpenResult {
        path: PathBuf,
        line: usize,
        start: usize,
        end: usize,
    },
    OpenAt {
        path: PathBuf,
        line: usize,
    },
    OpenProject(PathBuf),
    CloseProject,
    Panel(Panel),
    ProjectSearch,
    FindNext,
    FindPrevious,
    ReplaceOne,
    ReplaceAll,
    CloseFind,
    RefreshExplorer,
    ResolveConflict(usize),
}

pub fn show(ui: &mut Ui, app: &mut App) {
    let ctx = ui.ctx().clone();
    let (look, mode) = app.look(&ctx);
    let ndl = app.ndl_controls();
    let full = ui.max_rect();
    ui.painter()
        .rect_filled(full, 0.0, color(look.palette.surface_window));

    let mut acts: Vec<Act> = Vec::new();
    let gap = layout::GAP;
    let bar = full.with_max_y(full.top() + layout::APP_BAR);
    top_bar(ui, bar, app, &look, mode, ndl, &mut acts);

    let status = Rect::from_min_max(
        pos2(full.left() + gap, full.bottom() - STATUS_H),
        pos2(full.right() - gap, full.bottom()),
    );
    let body = Rect::from_min_max(
        pos2(full.left() + gap, bar.bottom()),
        pos2(full.right() - gap, status.top()),
    );
    let side_width = app.sidebar_width.clamp(MIN_SIDEBAR, MAX_SIDEBAR);
    let show_sidebar = app.sidebar_visible && body.width() > side_width + 360.0;
    let center = if show_sidebar {
        let side = Rect::from_min_max(body.min, pos2(body.left() + side_width, body.bottom()));
        island(ui, &look, side, "sidebar", |ui| {
            sidebar(ui, app, &look, &mut acts)
        });
        let handle = Rect::from_min_max(
            pos2(side.right(), body.top()),
            pos2(side.right() + gap, body.bottom()),
        );
        let response = ui
            .interact(handle, ui.scope_id().with("sidebar-resize"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        if response.dragged() {
            app.sidebar_width =
                (side_width + response.drag_delta().x).clamp(MIN_SIDEBAR, MAX_SIDEBAR);
            app.session_dirty = true;
        }
        Rect::from_min_max(pos2(side.right() + gap, body.top()), body.max)
    } else {
        body
    };
    let (editor_area, term_area) = if app.term.open && !app.term.tabs.is_empty() {
        let height = app.term.height.clamp(
            crate::terminal_ui::MIN_HEIGHT,
            (center.height() * 0.7).max(crate::terminal_ui::MIN_HEIGHT),
        );
        let split = center.bottom() - height;
        (
            Rect::from_min_max(center.min, pos2(center.right(), split - gap)),
            Some(Rect::from_min_max(pos2(center.left(), split), center.max)),
        )
    } else {
        (center, None)
    };
    island(ui, &look, editor_area, "editor", |ui| {
        workspace(ui, app, &look, &mut acts)
    });
    if let Some(term_area) = term_area {
        island(ui, &look, term_area, "terminal", |ui| {
            crate::terminal_ui::show(ui, app, &look)
        });
        let handle = Rect::from_min_max(
            pos2(term_area.left(), term_area.top() - gap),
            pos2(term_area.right(), term_area.top()),
        );
        let response = ui
            .interact(handle, ui.scope_id().with("terminal-resize"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeVertical);
        if response.dragged() {
            app.term.height =
                (term_area.height() - response.drag_delta().y).max(crate::terminal_ui::MIN_HEIGHT);
        }
    }
    status_bar(ui, status, app, &look, &mut acts);

    overlays::show(&ctx, app, &look);
    crate::lsp_ui::show(&ctx, app, &look);
    toasts(ui, app, &look);
    if ndl {
        chrome::resize_edges(ui, full);
    }
    for act in acts {
        apply(&ctx, app, act);
    }
}

fn apply(ctx: &egui::Context, app: &mut App, act: Act) {
    match act {
        Act::Run(cmd) => app.run(ctx, cmd),
        Act::Updates => app.updates.start(true),
        Act::Tab(i) => {
            if i < app.tabs.len() {
                app.active = i;
                app.focus_editor = true;
                app.session_dirty = true;
            }
        }
        Act::CloseTab(i) => app.close_tab(i),
        Act::Toggle(dir) => {
            if let Some(p) = app.project.as_mut() {
                p.explorer.toggle(&dir);
            }
        }
        Act::OpenFile(path) => {
            app.open_path(&path, None, true);
        }
        Act::OpenResult {
            path,
            line,
            start,
            end,
        } => {
            if app.open_path(&path, None, true) {
                app.select_range(line, start, end);
            }
        }
        Act::OpenAt { path, line } => {
            app.open_path(&path, Some(line), true);
        }
        Act::OpenProject(path) => {
            if path.is_dir() {
                app.open_project(path, true);
            } else {
                app.toast(tr("That folder no longer exists."));
            }
        }
        Act::CloseProject => app.close_project(),
        Act::Panel(panel) => {
            app.panel = panel;
            if panel == Panel::Search {
                app.psearch.focus = true;
            }
            if panel == Panel::Quality
                && app.project.is_some()
                && app.quality.report.is_none()
                && !app.quality.running
            {
                app.run_quality();
            }
        }
        Act::ProjectSearch => app.run_project_search(),
        Act::ReplaceInProject => app.replace_in_project(),
        Act::FindNext => app.find_step(true),
        Act::FindPrevious => app.find_step(false),
        Act::ReplaceOne => app.replace_current(),
        Act::ReplaceAll => app.replace_all(),
        Act::CloseFind => app.close_find(),
        Act::RefreshExplorer => {
            if let Some(p) = app.project.as_mut() {
                p.explorer.refresh();
            }
            app.refresh_git();
            app.list_files();
        }
        Act::ResolveConflict(i) => app.overlay = Overlay::Confirm(Confirm::Conflict(i)),
    }
}

/// The engineering suite's colours for the same palette.
pub fn eng_look(look: &Look) -> eng::Look {
    eng::Look::new(look.palette)
}

/// An island at exactly `rect`. The surface is painted at that size and the content is clipped to
/// it, so a row wider than the island can never stretch the surface over the gap and into its
/// neighbour (a frame that wraps its content grows with it).
pub fn island(ui: &mut Ui, look: &Look, rect: Rect, id: &str, add: impl FnOnce(&mut Ui)) {
    let surface = eng::island(&eng_look(look)).inner_margin(Margin::ZERO);
    ui.painter().add(surface.paint(rect));
    let mut content = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(id));
    content.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut content);
}

// --- Top bar -----------------------------------------------------------------------------------

fn top_bar(
    ui: &mut Ui,
    bar: Rect,
    app: &mut App,
    look: &Look,
    mode: Mode,
    ndl: bool,
    acts: &mut Vec<Act>,
) {
    let p = &look.palette;
    if chrome::drags_window(ndl) {
        chrome::drag_area(ui, bar);
    }
    let controls_left = ndl && chrome::side() == nodalia_theme::titlebar::Side::Left;
    let right_reserved = if ndl && !controls_left {
        chrome::CONTROLS_WIDTH
    } else {
        layout::GAP
    };
    let left_reserved = if controls_left {
        chrome::CONTROLS_WIDTH + layout::GAP
    } else {
        layout::GAP + chrome::leading_inset()
    };
    let inner = Rect::from_min_max(
        pos2(bar.left() + left_reserved, bar.top()),
        pos2(bar.right() - right_reserved, bar.bottom()),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let menu = icon_button(ui, look, "menu", tr("Main menu"), false);
            egui::Popup::menu(&menu).show(|ui| {
                ui.set_min_width(220.0);
                for (label, cmd) in [
                    (tr("Preferences"), Cmd::Preferences),
                    (tr("Keyboard shortcuts"), Cmd::KeyboardShortcuts),
                    (tr("About Código"), Cmd::About),
                ] {
                    if ui.button(label).clicked() {
                        acts.push(Act::Run(cmd));
                    }
                }
                if ui.button(tr("Check for updates…")).clicked() {
                    acts.push(Act::Updates);
                }
                ui.separator();
                for (label, cmd) in [
                    (tr("Open folder…"), Cmd::OpenFolder),
                    (tr("Open file…"), Cmd::OpenFile),
                    (tr("New file"), Cmd::NewFile),
                    (tr("Clone repository…"), Cmd::CloneRepository),
                ] {
                    if ui.button(label).clicked() {
                        acts.push(Act::Run(cmd));
                    }
                }
                ui.separator();
                if ui.button(tr("Quit")).clicked() {
                    acts.push(Act::Run(Cmd::Quit));
                }
            });
            if icon_button(
                ui,
                look,
                "sidebar",
                tr("Show or hide the sidebar"),
                app.sidebar_visible,
            )
            .clicked()
            {
                acts.push(Act::Run(Cmd::ToggleSidebar));
            }
            ui.add_space(4.0);
            logo(ui, 22.0);
            ui.label(
                RichText::new(crate::app::NAME)
                    .strong()
                    .size(font_size::LARGE)
                    .color(color(p.text_primary)),
            );

            // The palette, as a wide field in the middle of the bar.
            let rest = ui.available_width();
            let width = (rest - 460.0).clamp(160.0, 420.0);
            ui.add_space(((rest - width) / 2.0 - 190.0).max(8.0));
            let hint = match &app.project {
                Some(p) => p
                    .root
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                None => tr("Search files and commands").to_owned(),
            };
            if palette_button(ui, look, &hint, width).clicked() {
                acts.push(Act::Run(if app.project.is_some() {
                    Cmd::QuickOpen
                } else {
                    Cmd::CommandPalette
                }));
            }
            ui.add_space(10.0);
            actions(ui, app, look, acts);
        },
    );
    if ndl {
        chrome::controls(ui, bar, p, mode);
    }
}

/// The buttons that run things: run, stop, and the panels you want one click away.
fn actions(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    use crate::widgets::tool_button;
    let p = &look.palette;
    ui.spacing_mut().item_spacing.x = 2.0;
    let has_project = app.project.is_some();
    let running = crate::terminal_ui::task_running(app);
    let debugging = app.debug.active();
    let stopped = app.debug.phase == crate::debug_ui::Phase::Stopped;
    let hint = |cmd: Cmd| {
        cmd.shortcut()
            .map(|s| format!("{}  ({})", tr(cmd.label()), shortcut_label(&s)))
            .unwrap_or_else(|| tr(cmd.label()).to_string())
    };
    let go = color(p.status_success_fg);
    let stop = color(p.status_danger_fg);
    let step = color(p.accent_text);
    let mut act = |cmd: Cmd, name: &str, enabled: bool, tint: egui::Color32, ui: &mut Ui| {
        if tool_button(ui, look, name, tr(cmd.label()), &hint(cmd), enabled, tint) {
            acts.push(Act::Run(cmd));
        }
    };
    act(
        Cmd::RunProject,
        "play",
        has_project && !running && !debugging,
        go,
        ui,
    );
    act(
        Cmd::StartDebugging,
        "bug",
        has_project && !running && !debugging,
        go,
        ui,
    );
    if debugging {
        act(Cmd::DebugContinue, "play", stopped, go, ui);
        act(Cmd::DebugStepOver, "step-over", stopped, step, ui);
        act(Cmd::DebugStepInto, "step-into", stopped, step, ui);
        act(Cmd::DebugStepOut, "step-out", stopped, step, ui);
        act(Cmd::StopDebugging, "stop", true, stop, ui);
    } else {
        act(Cmd::StopRun, "stop", running, stop, ui);
    }
    ui.add_space(6.0);
    if icon_button(
        ui,
        look,
        "terminal",
        tr(Cmd::ToggleTerminal.label()),
        app.term.open,
    )
    .clicked()
    {
        acts.push(Act::Run(Cmd::ToggleTerminal));
    }
}

fn palette_button(ui: &mut Ui, look: &Look, text: &str, width: f32) -> egui::Response {
    let p = &look.palette;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    let fill = if response.hovered() {
        color(p.control_bg_hover)
    } else {
        color(p.control_field_bg)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(layout::FIELD_RADIUS), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(layout::FIELD_RADIUS),
        Stroke::new(1.0, color(p.border_default)),
        egui::StrokeKind::Inside,
    );
    if let Some(i) = nodalia_theme::icons::get("search") {
        let glyph =
            Rect::from_center_size(pos2(rect.left() + 16.0, rect.center().y), vec2(14.0, 14.0));
        nodalia_theme::icons::paint(
            ui.painter(),
            glyph,
            i,
            nodalia_theme::icons::Style::bold(color(p.text_tertiary)),
        );
    }
    ui.painter().text(
        pos2(rect.left() + 30.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        FontId::proportional(font_size::BODY),
        color(p.text_secondary),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    response
}

/// The app icon, drawn from the embedded PNG.
pub fn logo(ui: &mut Ui, size: f32) {
    let texture = crate::icon::texture(ui.ctx());
    ui.add(
        egui::Image::new(&texture)
            .fit_to_exact_size(vec2(size, size))
            .corner_radius(CornerRadius::same((size * 0.22) as u8)),
    );
}

// --- Sidebar -----------------------------------------------------------------------------------

/// Room between the sidebar island's edge and what it holds, as in the other Engineering apps.
const SIDEBAR_PAD: Margin = Margin {
    left: 10,
    right: 10,
    top: 10,
    bottom: 8,
};

fn sidebar(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    egui::Frame::NONE
        .inner_margin(SIDEBAR_PAD)
        .show(ui, |ui| sidebar_content(ui, app, look, acts));
}

/// The smallest side a sidebar tab button shrinks to.
const MIN_TAB: f32 = 24.0;

/// The side of a sidebar tab button: 28 points when the row has room, shrinking to 24 so the
/// whole row stays inside the sidebar island instead of running into the editor beside it.
fn tab_size(width: f32, count: usize, gap: f32) -> f32 {
    let n = count.max(1) as f32;
    ((width - gap * (n - 1.0)) / n).floor().clamp(MIN_TAB, 28.0)
}

/// Which of `count` sidebar tabs are drawn in a row `width` wide: all of them when they fit at
/// the smallest size, otherwise as many as leave room for the "more" button, with the `active`
/// one always among them so the open panel never hides in the menu.
fn visible_tabs(width: f32, count: usize, gap: f32, active: usize) -> Vec<usize> {
    let fit = ((width + gap) / (MIN_TAB + gap)).floor().max(0.0) as usize;
    if fit >= count {
        return (0..count).collect();
    }
    let shown = fit.saturating_sub(1).max(1);
    let mut tabs: Vec<usize> = (0..shown).collect();
    if let Some(last) = tabs.last_mut() {
        if active >= shown {
            *last = active;
        }
    }
    tabs
}

fn sidebar_content(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
    let panels = [
        (Panel::Explorer, "folder", tr("Files")),
        (Panel::Search, "search", tr("Search")),
        (Panel::Quality, "shield-check", tr("Quality")),
        (Panel::Problems, "warning", tr("Problems")),
        (Panel::Git, "branch", tr("Source control")),
        (Panel::GitHub, "brand-github", tr("GitHub")),
        (Panel::GitLab, "brand-gitlab", tr("GitLab")),
        (Panel::Debug, "bug", tr("Debug")),
        (Panel::Assistant, "sparkle", tr("Assistant")),
    ];
    // The tabs share the sidebar's width: they shrink a little before they would run past its
    // edge. Dragged narrower than the nine fit, the last ones move into a "more" menu, so the
    // row stays one line and the open panel stays on it.
    let gap = 2.0;
    let width = ui.available_width();
    let active = panels.iter().position(|p| p.0 == app.panel).unwrap_or(0);
    let shown = visible_tabs(width, panels.len(), gap, active);
    let overflow = shown.len() < panels.len();
    let size = tab_size(width, shown.len() + usize::from(overflow), gap);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for &i in &shown {
            let (panel, glyph, label) = panels[i];
            if icon_button_sized(ui, look, glyph, label, app.panel == panel, size).clicked() {
                acts.push(Act::Panel(panel));
            }
        }
        if overflow {
            let more =
                icon_button_sized(ui, look, "more-horizontal", tr("More panels"), false, size);
            egui::Popup::menu(&more).show(|ui| {
                for (i, (panel, _, label)) in panels.iter().enumerate() {
                    if !shown.contains(&i) && ui.button(*label).clicked() {
                        acts.push(Act::Panel(*panel));
                    }
                }
            });
        }
    });
    if app.panel != Panel::Explorer {
        eng::panel_header(
            ui,
            &eng_look(look),
            match app.panel {
                Panel::Explorer | Panel::Search => tr("Search"),
                Panel::Quality => tr("Quality"),
                Panel::Problems => tr("Problems"),
                Panel::Debug => tr("Debug"),
                Panel::Git => tr("Source control"),
                Panel::GitHub => tr("GitHub"),
                Panel::GitLab => tr("GitLab"),
                Panel::Assistant => tr("Assistant"),
            },
            |_| {},
        );
    }
    ui.add_space(4.0);
    match app.panel {
        Panel::Explorer => explorer(ui, app, look, acts),
        Panel::Search => search_panel(ui, app, look, acts),
        Panel::Problems => {
            if let Some((path, line)) = crate::problems_ui::panel(ui, app, look) {
                acts.push(Act::OpenAt { path, line });
            }
        }
        Panel::Git => {
            if let Some(path) = crate::vcs_ui::panel(ui, app, look).open {
                acts.push(Act::OpenAt { path, line: 0 });
            }
        }
        Panel::GitHub => {
            crate::github_ui::panel(ui, app, look);
        }
        Panel::GitLab => crate::gitlab_ui::panel(ui, app, look),
        Panel::Assistant => {
            crate::ai_ui::panel(ui, app, look);
        }
        Panel::Debug => {
            let outcome = crate::debug_ui::panel(ui, app, look);
            if let Some((path, line)) = outcome.open {
                acts.push(Act::OpenAt { path, line });
            }
            if outcome.retry {
                crate::debug_ui::start(app);
            }
        }
        Panel::Quality => {
            if app.project.is_none() {
                no_project(ui, app, look, acts);
            } else {
                let outcome = crate::quality_ui::panel(ui, app, look);
                if outcome.analyze {
                    acts.push(Act::Run(Cmd::AnalyzeProject));
                }
                if let Some((rel, line, start, end)) = outcome.open {
                    if let Some(root) = app.project.as_ref().map(|p| p.root.clone()) {
                        acts.push(Act::OpenResult {
                            path: root.join(rel),
                            line,
                            start,
                            end,
                        });
                    }
                }
            }
        }
    }
}

fn git_ink(look: &Look, status: Status) -> Color32 {
    let p = &look.palette;
    color(match status {
        Status::Modified | Status::Renamed => p.status_warning_fg,
        Status::Added | Status::Untracked => p.status_success_fg,
        Status::Deleted | Status::Conflicted => p.status_danger_fg,
    })
}

fn no_project(ui: &mut Ui, app: &App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    ui.add_space(12.0);
    ui.label(
        RichText::new(tr("No folder is open."))
            .color(color(p.text_secondary))
            .size(font_size::BODY),
    );
    ui.add_space(8.0);
    if cr::primary_button(ui, look, tr("Open folder…"), true).clicked() {
        acts.push(Act::Run(Cmd::OpenFolder));
    }
    if !app.settings.recent_projects.is_empty() {
        ui.add_space(16.0);
        ui.label(
            RichText::new(tr("Recent folders"))
                .strong()
                .color(color(p.text_primary)),
        );
        for path in app.settings.recent_projects.iter().take(8) {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            if cr::home_row(ui, look, "folder", &name, false)
                .on_hover_text(path.display().to_string())
                .clicked()
            {
                acts.push(Act::OpenProject(path.clone()));
            }
        }
    }
}

fn explorer(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    let Some(project) = app.project.as_ref() else {
        no_project(ui, app, look, acts);
        return;
    };
    let name = project
        .root
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(name.to_uppercase())
                .strong()
                .size(font_size::SMALL)
                .color(color(p.text_secondary)),
        );
        trailing(ui, |ui| {
            if small_icon_button(ui, look, "close", tr("Close folder"), false).clicked() {
                acts.push(Act::CloseProject);
            }
            if small_icon_button(ui, look, "refresh", tr("Refresh"), false).clicked() {
                acts.push(Act::RefreshExplorer);
            }
        });
    });
    let rows = project.explorer.rows();
    if project.explorer.root_loading() {
        ui.add_space(8.0);
        ui.label(
            RichText::new(tr("Loading…"))
                .size(font_size::SMALL)
                .color(color(p.text_tertiary)),
        );
    }
    let active_path = app
        .active_doc()
        .and_then(|d| d.path().map(std::path::Path::to_path_buf));
    let selected = project.explorer.selected.clone();
    let git: Option<&GitInfo> = project.git.as_ref();
    ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt("explorer")
        .show_rows(ui, ROW_H, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in rows.get(range).unwrap_or_default() {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                let is_active = active_path.as_ref() == Some(&row.entry.path)
                    || selected.as_ref() == Some(&row.entry.path);
                if is_active {
                    ui.painter()
                        .rect_filled(rect, CornerRadius::same(7), color(p.accent_subtle));
                } else if response.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::same(7),
                        color(p.control_bg_hover),
                    );
                }
                let x = rect.left() + 6.0 + row.depth as f32 * 14.0;
                let status = git.and_then(|g| g.status_of(&row.entry.path));
                let mut ink = if row.entry.ignored {
                    color(p.text_tertiary)
                } else if is_active {
                    color(p.accent_text)
                } else {
                    color(p.text_primary)
                };
                if let Some(s) = status {
                    ink = git_ink(look, s);
                }
                let painter = ui.painter();
                if row.entry.is_dir {
                    let chevron = if row.open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    };
                    if let Some(i) = nodalia_theme::icons::get(chevron) {
                        nodalia_theme::icons::paint(
                            painter,
                            Rect::from_center_size(
                                pos2(x + 6.0, rect.center().y),
                                vec2(12.0, 12.0),
                            ),
                            i,
                            nodalia_theme::icons::Style::bold(color(p.text_tertiary)),
                        );
                    }
                }
                let glyph = if row.entry.is_dir {
                    "folder"
                } else {
                    "file-text"
                };
                let icon_rect =
                    Rect::from_center_size(pos2(x + 24.0, rect.center().y), vec2(16.0, 16.0));
                let marked = !row.entry.is_dir
                    && crate::file_icons::paint(painter, look, icon_rect, &row.entry.name);
                if let Some(i) = nodalia_theme::icons::get(glyph).filter(|_| !marked) {
                    nodalia_theme::icons::paint(
                        painter,
                        Rect::from_center_size(pos2(x + 24.0, rect.center().y), vec2(14.0, 14.0)),
                        i,
                        nodalia_theme::icons::Style::bold(if row.entry.is_dir {
                            color(p.accent_default)
                        } else {
                            color(p.text_secondary)
                        }),
                    );
                }
                let room = rect.right() - 8.0 - (x + 38.0) - if row.loading { 16.0 } else { 0.0 };
                let galley = elided(
                    painter,
                    &row.entry.name,
                    FontId::proportional(font_size::BODY),
                    ink,
                    room,
                );
                let cut = galley.elided;
                painter.galley(
                    pos2(x + 38.0, rect.center().y - galley.size().y / 2.0),
                    galley,
                    ink,
                );
                if cut && response.hovered() {
                    response.clone().on_hover_text(&row.entry.name);
                }
                if row.loading {
                    painter.text(
                        pos2(rect.right() - 12.0, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        "…",
                        FontId::proportional(font_size::BODY),
                        color(p.text_tertiary),
                    );
                }
                if response.clicked() {
                    if row.entry.is_dir {
                        acts.push(Act::Toggle(row.entry.path.clone()));
                    } else {
                        acts.push(Act::OpenFile(row.entry.path.clone()));
                    }
                }
            }
        });
}

/// One line of `text` that never grows past `room` points: what does not fit is replaced by `…`,
/// so a long name stays inside its panel instead of running over the editor.
pub fn elided(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    ink: egui::Color32,
    room: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, ink);
    job.wrap = egui::text::TextWrapping {
        max_width: room.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

fn search_panel(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    let Some(root) = app.project.as_ref().map(|p| p.root.clone()) else {
        no_project(ui, app, look, acts);
        return;
    };
    let mut changed = false;
    let focus = std::mem::take(&mut app.psearch.focus);
    cr::field_frame(look)
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.psearch.query.pattern)
                        .hint_text(tr("Search in the folder"))
                        .frame(egui::Frame::NONE)
                        .desired_width(ui.available_width() - 90.0)
                        .align(egui::Align2::LEFT_CENTER),
                );
                if focus {
                    response.request_focus();
                }
                if response.changed() {
                    changed = true;
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    changed = true;
                }
                let q = &mut app.psearch.query;
                if toggle_chip(ui, look, "Aa", tr("Match case"), q.case_sensitive).clicked() {
                    q.case_sensitive = !q.case_sensitive;
                    changed = true;
                }
                if toggle_chip(ui, look, "ab", tr("Whole word"), q.whole_word).clicked() {
                    q.whole_word = !q.whole_word;
                    changed = true;
                }
                if toggle_chip(ui, look, ".*", tr("Regular expression"), q.regex).clicked() {
                    q.regex = !q.regex;
                    changed = true;
                }
            });
        });
    if changed {
        app.psearch.confirm = false;
        acts.push(Act::ProjectSearch);
    }
    ui.add_space(4.0);
    cr::field_frame(look)
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut app.psearch.replacement)
                    .hint_text(tr("Replace with"))
                    .frame(egui::Frame::NONE)
                    .desired_width(ui.available_width())
                    .align(egui::Align2::LEFT_CENTER),
            );
            if r.changed() {
                app.psearch.confirm = false;
            }
        });
    let hit_count = match &app.psearch.result {
        Some(Ok(r)) => r.hits.len(),
        _ => 0,
    };
    if hit_count > 0 {
        let files = match &app.psearch.result {
            Some(Ok(r)) => {
                let mut seen: Vec<&std::path::Path> =
                    r.hits.iter().map(|h| h.path.as_path()).collect();
                seen.dedup();
                seen.len()
            }
            _ => 0,
        };
        ui.add_space(4.0);
        let label = if app.psearch.confirm {
            trf(
                "Replace {} matches in {} files? Press again",
                &[&hit_count.to_string(), &files.to_string()],
            )
        } else {
            tr("Replace all").to_owned()
        };
        let ready = !app.psearch.replacing;
        if cr::secondary_button(ui, look, &label, ready).clicked() {
            if app.psearch.confirm {
                acts.push(Act::ReplaceInProject);
            } else {
                app.psearch.confirm = true;
            }
        }
    }
    ui.add_space(6.0);
    match &app.psearch.result {
        None => {
            if app.psearch.running {
                ui.label(RichText::new(tr("Searching…")).color(color(p.text_secondary)));
            }
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(color(p.status_danger_fg)));
        }
        Some(Ok(result)) => {
            let summary = if result.hits.is_empty() {
                tr("No results.").to_owned()
            } else {
                trf(
                    "{} results",
                    &[&format!(
                        "{}{}",
                        result.hits.len(),
                        if result.truncated { "+" } else { "" }
                    )],
                )
            };
            ui.label(
                RichText::new(summary)
                    .size(font_size::SMALL)
                    .color(color(p.text_secondary)),
            );
            ui.add_space(2.0);
            // One row per hit, with the file's name above the first of its hits.
            let hits = &result.hits;
            ScrollArea::vertical()
                .auto_shrink(false)
                .id_salt("search-results")
                .show_rows(ui, ROW_H, hits.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for i in range {
                        let Some(hit) = hits.get(i) else { continue };
                        let (rect, response) = ui
                            .allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(7),
                                color(p.control_bg_hover),
                            );
                        }
                        let file = hit.path.to_string_lossy();
                        let name = file.rsplit('/').next().unwrap_or(&file);
                        let preview = hit.preview.trim_start();
                        let painter = ui.painter();
                        let label = painter.layout_no_wrap(
                            format!("{name}:{}", hit.line + 1),
                            FontId::proportional(font_size::SMALL),
                            color(p.accent_text),
                        );
                        let label_w = label.size().x;
                        painter.galley(
                            pos2(rect.left() + 6.0, rect.center().y - label.size().y / 2.0),
                            label,
                            color(p.accent_text),
                        );
                        let text = painter.layout_no_wrap(
                            preview.to_owned(),
                            FontId::monospace(font_size::SMALL),
                            color(p.text_secondary),
                        );
                        let clip = painter.clip_rect().intersect(rect);
                        painter.with_clip_rect(clip).galley(
                            pos2(
                                rect.left() + 14.0 + label_w,
                                rect.center().y - text.size().y / 2.0,
                            ),
                            text,
                            color(p.text_secondary),
                        );
                        if response.clicked() {
                            let trimmed = hit.preview.len() - preview.len();
                            acts.push(Act::OpenResult {
                                path: root.join(&hit.path),
                                line: hit.line,
                                start: hit.start,
                                end: hit.end,
                            });
                            let _ = trimmed;
                        }
                        response.on_hover_text(file.into_owned());
                    }
                });
        }
    }
}

// --- Editor island -----------------------------------------------------------------------------

fn workspace(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    if app.tabs.is_empty() && app.opening.is_empty() {
        welcome(ui, app, look, acts);
        return;
    }
    tab_strip(ui, app, look, acts);
    if app.tabs.is_empty() {
        opening_page(ui, app, look);
        return;
    }
    breadcrumbs(ui, app, look);
    let conflict = app.active_doc().is_some_and(|d| d.conflict);
    if conflict {
        banner(
            ui,
            look,
            tr("This file changed on disk while you had unsaved edits."),
            |ui| {
                if cr::secondary_button(ui, look, tr("Resolve…"), true).clicked() {
                    acts.push(Act::ResolveConflict(app.active));
                }
            },
        );
    }
    if app.find.open {
        find_bar(ui, app, look, acts);
    }
    let focus = std::mem::take(&mut app.focus_editor)
        && matches!(app.overlay, Overlay::None)
        && !app.find.focus;
    let opts = app.editor_options(&look.palette);
    let editor_look = crate::syntax_theme::editor_look(look, &opts.colors);
    let now = ui.ctx().input(|i| i.time);
    let rect = ui.available_rect_before_wrap();
    let ctx = ui.ctx().clone();

    // The side that has the keyboard follows the active tab; a file that was closed is replaced.
    let ids: Vec<DocId> = app.tabs.iter().map(|t| t.doc.id()).collect();
    let active_id = app.tabs.get(app.active).map(|t| t.doc.id());
    if let (Some(split), Some(active_id)) = (app.split.as_mut(), active_id) {
        let (own, other) = if split.right_focused {
            (&mut split.right, &mut split.left)
        } else {
            (&mut split.left, &mut split.right)
        };
        *own = active_id;
        if !ids.contains(other) {
            *other = active_id;
        }
    }

    let Some(split) = app
        .split
        .as_ref()
        .map(|s| (s.left, s.right, s.right_focused))
    else {
        let output = draw_pane(
            ui,
            app,
            rect,
            app.active,
            false,
            &opts,
            &editor_look,
            focus,
            now,
        );
        if let Some(output) = output {
            app.editor_output(&ctx, output);
        }
        return;
    };
    let (left_id, right_id, right_focused) = split;
    let half = ((rect.width() - 1.0) / 2.0).floor();
    let left_rect = Rect::from_min_size(rect.min, vec2(half, rect.height()));
    let right_rect = Rect::from_min_max(pos2(rect.right() - half, rect.top()), rect.max);
    ui.painter().line_segment(
        [
            pos2(left_rect.right() + 0.5, rect.top()),
            pos2(left_rect.right() + 0.5, rect.bottom()),
        ],
        Stroke::new(1.0, color(look.palette.border_default)),
    );
    let index_of = |id: DocId| ids.iter().position(|d| *d == id).unwrap_or(app.active);
    let (left_index, right_index) = (index_of(left_id), index_of(right_id));
    let twin = left_id == right_id;
    let left_out = draw_pane(
        ui,
        app,
        left_rect,
        left_index,
        false,
        &opts,
        &editor_look,
        focus && !right_focused,
        now,
    );
    let right_out = draw_pane(
        ui,
        app,
        right_rect,
        right_index,
        twin,
        &opts,
        &editor_look,
        focus && right_focused,
        now,
    );
    // A click in the other side gives it the keyboard and makes its file the active one.
    let (mine, theirs) = if right_focused {
        (right_out, left_out)
    } else {
        (left_out, right_out)
    };
    if let Some(theirs) = theirs.filter(|o| o.clicked) {
        let target = if right_focused {
            left_index
        } else {
            right_index
        };
        if let Some(split) = app.split.as_mut() {
            split.right_focused = !right_focused;
        }
        app.active = target;
        app.focus_editor = true;
        app.session_dirty = true;
        app.editor_output(&ctx, theirs);
    } else if let Some(mine) = mine {
        app.editor_output(&ctx, mine);
    }
}

/// One editor pane showing the tab at `index`. `twin` draws the split's own second view of a
/// file that the other pane shows too.
#[allow(clippy::too_many_arguments)]
fn draw_pane(
    ui: &mut Ui,
    app: &mut App,
    rect: Rect,
    index: usize,
    twin: bool,
    opts: &editor::Options,
    look: &Look,
    focus: bool,
    now: f64,
) -> Option<editor::Output> {
    let App {
        tabs,
        find,
        debug,
        split,
        ..
    } = app;
    let matcher = if find.open {
        find.matcher.as_ref()
    } else {
        None
    };
    let tab = tabs.get_mut(index)?;
    match tab.doc.path() {
        Some(path) => {
            tab.view.breakpoints = debug.lines_of(path);
            tab.view.exec_line = debug.exec_line(path);
        }
        None => {
            tab.view.breakpoints.clear();
            tab.view.exec_line = None;
        }
    }
    let view = match (twin, split.as_mut()) {
        (true, Some(split)) => {
            split.twin.breakpoints = tab.view.breakpoints.clone();
            split.twin.exec_line = tab.view.exec_line;
            split.twin.marks = tab.view.marks.clone();
            split.twin.blame = tab.view.blame.clone();
            split.twin.diagnostics = tab.view.diagnostics.clone();
            &mut split.twin
        }
        _ => &mut tab.view,
    };
    Some(
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            editor::show(ui, &mut tab.doc, view, opts, look, matcher, focus, now)
        })
        .inner,
    )
}

fn banner(ui: &mut Ui, look: &Look, text: &str, add: impl FnOnce(&mut Ui)) {
    let p = &look.palette;
    egui::Frame::NONE
        .fill(color(p.status_warning_bg))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).color(color(p.status_warning_fg)));
                trailing(ui, add);
            });
        });
}

/// Height of the path bar under the tabs.
const CRUMB_H: f32 = 24.0;

/// The folders of `relative` as path-bar parts: only the last few when it is deep, led by `…`.
fn crumb_parts(relative: &std::path::Path) -> Vec<String> {
    let mut parts: Vec<String> = relative
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    const KEEP: usize = 6;
    let cut = parts.len().saturating_sub(KEEP);
    if cut > 0 {
        parts.drain(..cut);
        parts.insert(0, "…".to_owned());
    }
    parts
}

/// The path of the file in view, folder by folder from the project's root, so you always know
/// where you are. The last part is the file itself and reads stronger.
fn breadcrumbs(ui: &mut Ui, app: &App, look: &Look) {
    let Some(tab) = app.tabs.get(app.active) else {
        return;
    };
    let Some(path) = tab.doc.path() else {
        return;
    };
    let p = &look.palette;
    let relative = app
        .project
        .as_ref()
        .and_then(|project| path.strip_prefix(&project.root).ok())
        .unwrap_or(path);
    let parts = crumb_parts(relative);
    let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), CRUMB_H), Sense::hover());
    let painter = ui.painter_at(strip);
    painter.rect_filled(strip, 0.0, color(p.surface_window));
    let font = egui::FontId::proportional(12.0);
    let mut x = strip.left() + 14.0;
    let last = parts.len().saturating_sub(1);
    for (i, part) in parts.iter().enumerate() {
        let tone = if i == last {
            color(p.text_primary)
        } else {
            color(p.text_tertiary)
        };
        let galley = painter.layout_no_wrap(part.clone(), font.clone(), tone);
        if x + galley.size().x > strip.right() - 8.0 {
            break;
        }
        let width = galley.size().x;
        painter.galley(
            pos2(x, strip.center().y - galley.size().y / 2.0),
            galley,
            tone,
        );
        x += width;
        if i != last {
            if let Some(icon) = nodalia_theme::icons::get("chevron-right") {
                nodalia_theme::icons::paint(
                    &painter,
                    Rect::from_center_size(pos2(x + 9.0, strip.center().y), vec2(10.0, 10.0)),
                    icon,
                    nodalia_theme::icons::Style::bold(color(p.text_tertiary)),
                );
            }
            x += 18.0;
        }
    }
}

fn tab_strip(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), TAB_H), Sense::hover());
    ui.painter().line_segment(
        [strip.left_bottom(), strip.right_bottom()],
        Stroke::new(1.0, color(p.border_default)),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(strip)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.add_space(6.0);
            ScrollArea::horizontal()
                .id_salt("tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .max_width(strip.width() - 40.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for (i, tab) in app.tabs.iter().enumerate() {
                            let name = tab
                                .doc
                                .file_name()
                                .unwrap_or_else(|| tr("Untitled").to_owned());
                            let dirty = tab.doc.is_dirty();
                            let selected = i == app.active;
                            file_tab(ui, look, &name, dirty, selected, i, acts, selected);
                        }
                        for job in &app.opening {
                            let name = job
                                .path
                                .file_name()
                                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                            opening_tab(ui, look, &name);
                        }
                    });
                });
            if small_icon_button(ui, look, "plus", tr("New file"), false).clicked() {
                acts.push(Act::Run(Cmd::NewFile));
            }
        },
    );
}

/// The stand-in for a tab whose file is still being read.
fn opening_tab(ui: &mut Ui, look: &Look, name: &str) {
    let p = &look.palette;
    let galley = ui.painter().layout_no_wrap(
        name.to_owned(),
        FontId::proportional(font_size::BODY),
        color(p.text_tertiary),
    );
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x + 44.0, 26.0), Sense::hover());
    let spinner =
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(14.0, 14.0));
    ui.put(spinner, egui::Spinner::new().size(14.0));
    ui.painter().galley(
        pos2(rect.left() + 32.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color(p.text_tertiary),
    );
}

/// What the editor area shows while the only file being opened is still being read.
fn opening_page(ui: &mut Ui, app: &App, look: &Look) {
    let name = app.opening.first().map_or_else(String::new, |o| {
        o.path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    });
    let rect = ui.available_rect_before_wrap();
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        crate::i18n::trf("Opening {}…", &[&name]),
        FontId::proportional(font_size::BODY),
        color(look.palette.text_tertiary),
    );
}

#[allow(clippy::too_many_arguments)]
fn file_tab(
    ui: &mut Ui,
    look: &Look,
    name: &str,
    dirty: bool,
    selected: bool,
    index: usize,
    acts: &mut Vec<Act>,
    scroll_to: bool,
) {
    let p = &look.palette;
    let font = FontId::proportional(font_size::BODY);
    let ink = if selected {
        color(p.text_primary)
    } else {
        color(p.text_secondary)
    };
    let galley = ui.painter().layout_no_wrap(name.to_owned(), font, ink);
    let width = galley.size().x
        + if crate::file_icons::has(name) {
            72.0
        } else {
            50.0
        };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    if selected && scroll_to {
        ui.scroll_to_rect(rect, None);
    }
    let fill = if selected {
        color(p.control_bg_hover)
    } else if response.hovered() {
        color(p.control_bg_hover).gamma_multiply(0.5)
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    let marked = crate::file_icons::paint(
        ui.painter(),
        look,
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0)),
        name,
    );
    let text_x = if marked { 32.0 } else { 10.0 };
    ui.painter().galley(
        pos2(
            rect.left() + text_x,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        ink,
    );
    let close =
        Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(18.0, 18.0));
    let over_close = response
        .hover_pos()
        .is_some_and(|pos| close.expand(2.0).contains(pos));
    if dirty && !(response.hovered() && over_close) {
        ui.painter()
            .circle_filled(close.center(), 4.0, color(p.accent_default));
    } else if selected || response.hovered() {
        if over_close {
            ui.painter()
                .rect_filled(close, CornerRadius::same(6), color(p.control_bg_hover));
        }
        if let Some(i) = nodalia_theme::icons::get("close") {
            nodalia_theme::icons::paint(
                ui.painter(),
                close.shrink(4.0),
                i,
                nodalia_theme::icons::Style::bold(color(p.text_secondary)),
            );
        }
    }
    if response.middle_clicked() || (response.clicked() && over_close) {
        acts.push(Act::CloseTab(index));
    } else if response.clicked() {
        acts.push(Act::Tab(index));
    }
}

fn find_bar(ui: &mut Ui, app: &mut App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    egui::Frame::NONE
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            ui.horizontal(|ui| {
                cr::field_frame(look)
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        let width = (ui.available_width() - 250.0).clamp(140.0, 360.0);
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut app.find.query.pattern)
                                .hint_text(tr("Find"))
                                .frame(egui::Frame::NONE)
                                .desired_width(width)
                                .align(egui::Align2::LEFT_CENTER),
                        );
                        if std::mem::take(&mut app.find.focus) {
                            response.request_focus();
                            // Select the pattern so typing replaces it.
                            if let Some(mut state) =
                                egui::TextEdit::load_state(ui.ctx(), response.id)
                            {
                                let len = app.find.query.pattern.chars().count();
                                state
                                    .cursor
                                    .set_char_range(Some(egui::text::CCursorRange::two(
                                        egui::text::CCursor::new(0),
                                        egui::text::CCursor::new(len),
                                    )));
                                state.store(ui.ctx(), response.id);
                            }
                        }
                        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            let back = ui.input(|i| i.modifiers.shift);
                            acts.push(if back {
                                Act::FindPrevious
                            } else {
                                Act::FindNext
                            });
                            response.request_focus();
                        }
                        let q = &mut app.find.query;
                        if toggle_chip(ui, look, "Aa", tr("Match case"), q.case_sensitive).clicked()
                        {
                            q.case_sensitive = !q.case_sensitive;
                        }
                        if toggle_chip(ui, look, "ab", tr("Whole word"), q.whole_word).clicked() {
                            q.whole_word = !q.whole_word;
                        }
                        if toggle_chip(ui, look, ".*", tr("Regular expression"), q.regex).clicked()
                        {
                            q.regex = !q.regex;
                        }
                    });
                let info = if let Some(e) = &app.find.error {
                    (e.clone(), p.status_danger_fg)
                } else if app.find.query.pattern.is_empty() {
                    (String::new(), p.text_secondary)
                } else if app.find.count == 0 {
                    (tr("No results").to_owned(), p.status_warning_fg)
                } else {
                    let n = app.find.count.to_string();
                    match app.find.current {
                        Some(c) => (
                            trf("{} of {}", &[&(c + 1).to_string(), &n]),
                            p.text_secondary,
                        ),
                        None => (trf("{} matches", &[&n]), p.text_secondary),
                    }
                };
                ui.label(
                    RichText::new(info.0)
                        .size(font_size::SMALL)
                        .color(color(info.1)),
                );
                if small_icon_button(ui, look, "arrow-up", tr("Previous match"), false).clicked() {
                    acts.push(Act::FindPrevious);
                }
                if small_icon_button(ui, look, "arrow-down", tr("Next match"), false).clicked() {
                    acts.push(Act::FindNext);
                }
                if small_icon_button(ui, look, "replace", tr("Show replace"), app.find.replace)
                    .clicked()
                {
                    app.find.replace = !app.find.replace;
                }
                trailing(ui, |ui| {
                    if small_icon_button(ui, look, "close", tr("Close"), false).clicked() {
                        acts.push(Act::CloseFind);
                    }
                });
            });
            if app.find.replace {
                ui.horizontal(|ui| {
                    cr::field_frame(look)
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            let width = (ui.available_width() - 250.0).clamp(140.0, 360.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut app.find.with)
                                    .hint_text(tr("Replace with"))
                                    .frame(egui::Frame::NONE)
                                    .desired_width(width + 78.0)
                                    .align(egui::Align2::LEFT_CENTER),
                            );
                        });
                    if cr::secondary_button(ui, look, tr("Replace"), true).clicked() {
                        acts.push(Act::ReplaceOne);
                    }
                    if cr::secondary_button(ui, look, tr("Replace all"), true).clicked() {
                        acts.push(Act::ReplaceAll);
                    }
                });
            }
        });
}

fn welcome(ui: &mut Ui, app: &App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    let rect = ui.max_rect();
    let width = 420.0_f32.min(rect.width() - 40.0);
    let content = Rect::from_center_size(
        pos2(
            rect.center().x,
            rect.top() + (rect.height() * 0.42).max(220.0),
        ),
        vec2(width, 10.0),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(content.left(), rect.top() + 56.0),
                pos2(content.right(), rect.bottom() - 16.0),
            ))
            .layout(Layout::top_down(Align::Center)),
        |ui| {
            logo(ui, 72.0);
            ui.add_space(10.0);
            ui.label(
                RichText::new(crate::app::NAME)
                    .strong()
                    .size(font_size::TITLE)
                    .color(color(p.text_primary)),
            );
            ui.label(
                RichText::new(tr("Code in any language, with AI beside you."))
                    .color(color(p.text_secondary)),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let total = 120.0 + 100.0 + 120.0 + 150.0 + 24.0;
                ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
                if cr::primary_button_min(ui, look, tr("Open folder…"), true, 120.0).clicked() {
                    acts.push(Act::Run(Cmd::OpenFolder));
                }
                if cr::secondary_button_min(ui, look, tr("Open file…"), true, 100.0).clicked() {
                    acts.push(Act::Run(Cmd::OpenFile));
                }
                if cr::secondary_button_min(ui, look, tr("New file"), true, 120.0).clicked() {
                    acts.push(Act::Run(Cmd::NewFile));
                }
                if cr::secondary_button_min(ui, look, tr("Clone repository…"), true, 150.0)
                    .clicked()
                {
                    acts.push(Act::Run(Cmd::CloneRepository));
                }
            });
            if !app.settings.recent_projects.is_empty() {
                ui.add_space(22.0);
                ui.label(
                    RichText::new(tr("Recent folders"))
                        .strong()
                        .color(color(p.text_primary)),
                );
                ui.add_space(4.0);
                for path in app.settings.recent_projects.iter().take(6) {
                    let name = path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                    if cr::home_row(ui, look, "folder", &name, false)
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        acts.push(Act::OpenProject(path.clone()));
                    }
                }
            }
            ui.add_space(20.0);
            let hint = |ui: &mut Ui, cmd: Cmd| {
                let keys = cmd
                    .shortcut()
                    .map(|s| shortcut_label(&s))
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!("{}   {keys}", tr(cmd.label())))
                        .size(font_size::SMALL)
                        .color(color(p.text_tertiary)),
                );
            };
            hint(ui, Cmd::CommandPalette);
            hint(ui, Cmd::QuickOpen);
        },
    );
}

pub fn shortcut_label(s: &codigo_engine::Shortcut) -> String {
    let mac = cfg!(target_os = "macos");
    let mut parts: Vec<String> = Vec::new();
    if s.primary {
        parts.push(if mac { "⌘" } else { "Ctrl" }.to_owned());
    }
    if s.alt {
        parts.push(if mac { "⌥" } else { "Alt" }.to_owned());
    }
    if s.shift {
        parts.push(if mac { "⇧" } else { "Shift" }.to_owned());
    }
    parts.push(s.key.label().to_owned());
    parts.join(if mac { "" } else { "+" })
}

// --- Status bar --------------------------------------------------------------------------------

fn status_bar(ui: &mut Ui, rect: Rect, app: &App, look: &Look, acts: &mut Vec<Act>) {
    let p = &look.palette;
    let ink = color(p.text_secondary);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.add_space(6.0);
            let small = |text: String| RichText::new(text).font(eng::caption()).color(ink);
            // Numbers and positions are set in the suite's mono face so columns line up.
            let value = |text: String| {
                RichText::new(text)
                    .font(FontId::new(
                        eng::size::CAPTION + 0.5,
                        egui::FontFamily::Monospace,
                    ))
                    .color(color(p.text_primary))
            };
            if let Some(git) = app.project.as_ref().and_then(|p| p.git.as_ref()) {
                icon(ui, "branch", 13.0, ink);
                let branch = git
                    .branch
                    .clone()
                    .unwrap_or_else(|| tr("detached").to_owned());
                let mut text = branch;
                if git.ahead > 0 {
                    text.push_str(&format!(" ↑{}", git.ahead));
                }
                if git.behind > 0 {
                    text.push_str(&format!(" ↓{}", git.behind));
                }
                ui.label(small(text));
            }
            let counts = app.lsp.totals();
            if app.lsp.enabled() {
                let tip = trf(
                    "{} errors, {} warnings",
                    &[&counts.errors.to_string(), &counts.warnings.to_string()],
                );
                let mut clicked = false;
                for (text, ink) in [
                    (format!("✕ {}", counts.errors), p.status_danger_fg),
                    (format!("▲ {}", counts.warnings), p.status_warning_fg),
                ] {
                    let dim = counts.errors + counts.warnings == 0;
                    let r = ui
                        .add(
                            egui::Label::new(
                                RichText::new(text)
                                    .size(font_size::SMALL)
                                    .color(color(if dim { p.text_tertiary } else { ink })),
                            )
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(tip.clone());
                    clicked |= r.clicked();
                }
                if clicked {
                    acts.push(Act::Run(Cmd::ShowProblems));
                }
            }
            let Some(doc) = app.active_doc() else {
                return;
            };
            if let Some(status) = app.lsp.status_for(doc.language().id) {
                use codigo_engine::ServerState;
                let name = status.name.to_owned();
                match status.state {
                    ServerState::Starting => {
                        ui.label(small(trf("{} is starting…", &[&name])));
                    }
                    ServerState::Ready(None) => {
                        ui.label(small(name));
                    }
                    ServerState::Ready(Some(progress)) => {
                        ui.label(small(format!("{name} · {progress}")));
                    }
                    ServerState::Missing(install) => {
                        ui.label(small(trf("{} is not installed", &[&name])))
                            .on_hover_text(trf("Install it with: {}", &[install]));
                    }
                    ServerState::Failed(why) => {
                        ui.label(small(trf("{} stopped", &[&name])))
                            .on_hover_text(why);
                    }
                }
            }
            trailing(ui, |ui| {
                ui.add_space(6.0);
                let language = ui
                    .add(
                        egui::Label::new(small(tr(doc.language().name).to_owned()))
                            .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr("Change the language of this file"));
                if language.clicked() {
                    acts.push(Act::Run(Cmd::ChangeLanguage));
                }
                let charset = doc.buffer().charset();
                let encoding = ui
                    .add(
                        egui::Label::new(value(if charset.is_utf8() && doc.buffer().bom() {
                            "UTF-8 BOM".to_owned()
                        } else {
                            charset.label().to_owned()
                        }))
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr("Reopen with encoding…"));
                if encoding.clicked() {
                    acts.push(Act::Run(Cmd::ReopenWithEncoding));
                }
                let (eol, to_eol) = match doc.line_ending() {
                    LineEnding::Lf => ("LF", Cmd::ConvertToCrlf),
                    LineEnding::CrLf => ("CRLF", Cmd::ConvertToLf),
                };
                let eol = ui
                    .add(egui::Label::new(value(eol.to_owned())).sense(Sense::click()))
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr(to_eol.label()));
                if eol.clicked() {
                    acts.push(Act::Run(to_eol));
                }
                let (indent, to_indent) = match doc.buffer().indent {
                    codigo_text::Indent::Tabs => (tr("Tabs").to_owned(), Cmd::IndentWithSpaces),
                    codigo_text::Indent::Spaces(n) => {
                        (trf("Spaces: {}", &[&n.to_string()]), Cmd::IndentWithTabs)
                    }
                };
                let indent = ui
                    .add(egui::Label::new(small(indent)).sense(Sense::click()))
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr(to_indent.label()));
                if indent.clicked() {
                    acts.push(Act::Run(to_indent));
                }
                let b = doc.buffer();
                let (line, col) = b.line_col(b.primary().head);
                let position = ui
                    .add(
                        egui::Label::new(value(trf(
                            "Line {}, column {}",
                            &[&(line + 1).to_string(), &(col + 1).to_string()],
                        )))
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(tr("Go to line…"));
                if position.clicked() {
                    acts.push(Act::Run(Cmd::GoToLine));
                }
                let n = b.selections().len();
                if n > 1 {
                    ui.label(small(trf("{} cursors", &[&n.to_string()])));
                }
            });
        },
    );
}

// --- Toasts ------------------------------------------------------------------------------------

fn toasts(ui: &mut Ui, app: &App, look: &Look) {
    let p = &look.palette;
    let full = ui.max_rect();
    let mut y = full.bottom() - STATUS_H - 12.0;
    for toast in app.toasts.iter().rev() {
        let galley = ui.painter().layout(
            toast.text.clone(),
            FontId::proportional(font_size::BODY),
            color(p.text_primary),
            360.0,
        );
        let size = galley.size() + vec2(28.0, 18.0);
        let rect = Rect::from_min_size(pos2(full.right() - size.x - 16.0, y - size.y), size);
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("codigo-toast"),
        ));
        painter.rect_filled(rect, CornerRadius::same(12), color(p.surface_panel));
        painter.rect_stroke(
            rect,
            CornerRadius::same(12),
            Stroke::new(1.0, color(p.border_default)),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + vec2(14.0, 9.0), galley, color(p.text_primary));
        y = rect.top() - 8.0;
    }
}

#[cfg(test)]
mod crumb_tests {
    use super::crumb_parts;
    use std::path::Path;

    #[test]
    fn a_shallow_path_is_shown_whole() {
        assert_eq!(
            crumb_parts(Path::new("src/ui/mod.rs")),
            ["src", "ui", "mod.rs"]
        );
    }

    #[test]
    fn a_deep_path_keeps_the_last_folders_behind_an_ellipsis() {
        let parts = crumb_parts(Path::new("a/b/c/d/e/f/g/h.rs"));
        assert_eq!(parts.first().map(String::as_str), Some("…"));
        assert_eq!(parts.last().map(String::as_str), Some("h.rs"));
        assert_eq!(parts.len(), 7);
    }

    #[test]
    fn roots_and_dots_are_not_parts() {
        assert_eq!(crumb_parts(Path::new("/./x/y.rs")), ["x", "y.rs"]);
        assert!(crumb_parts(Path::new("")).is_empty());
    }
}

#[cfg(test)]
mod tab_tests {
    use super::{elided, tab_size, visible_tabs};

    /// The row of nine tabs and its gaps are never wider than the sidebar gives it, down to the
    /// narrowest size at which they still fit on one row.
    #[test]
    fn the_tab_row_never_runs_past_its_width() {
        for width in 9 * 24 + 16..600 {
            let width = width as f32;
            let size = tab_size(width, 9, 2.0);
            assert!(9.0 * size + 16.0 <= width, "{width}: {size}");
            assert!((24.0..=28.0).contains(&size));
        }
    }

    #[test]
    fn a_wide_sidebar_keeps_the_usual_size_and_a_tiny_one_shrinks() {
        assert_eq!(tab_size(400.0, 9, 2.0), 28.0);
        assert_eq!(tab_size(100.0, 9, 2.0), 24.0);
        assert_eq!(tab_size(100.0, 0, 2.0), 28.0);
    }

    /// Nine tabs fit down to 232 points; below that the rest go into the menu, one row, and the
    /// open panel stays drawn.
    #[test]
    fn a_narrow_row_keeps_one_line_and_the_open_panel() {
        assert_eq!(visible_tabs(232.0, 9, 2.0, 0).len(), 9);
        for width in 40..232 {
            let width = width as f32;
            for active in 0..9 {
                let shown = visible_tabs(width, 9, 2.0, active);
                assert!(shown.len() < 9 && !shown.is_empty(), "{width}");
                assert!(shown.contains(&active), "{width}: panel {active} hidden");
                // The shown tabs and the "more" button fit the row, but for the last-resort one.
                let size = tab_size(width, shown.len() + 1, 2.0);
                if width >= 74.0 {
                    assert!((shown.len() as f32 + 1.0) * size + shown.len() as f32 * 2.0 <= width);
                }
                let mut unique = shown.clone();
                unique.sort_unstable();
                unique.dedup();
                assert_eq!(unique.len(), shown.len());
            }
        }
    }

    /// A long file name is cut with `…` inside the room it is given; a short one is untouched.
    #[test]
    fn a_long_name_is_elided_to_its_room() {
        let ctx = egui::Context::default();
        let mut checked = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().clone();
            let font = egui::FontId::proportional(13.0);
            let long = "0b8b2e53-bf2b-4910-b3e0-93a2e7f1b6d4-a-very-long-folder-name";
            let galley = elided(&painter, long, font.clone(), egui::Color32::WHITE, 120.0);
            assert!(galley.elided, "the name does not fit");
            assert!(galley.size().x <= 120.5, "width {}", galley.size().x);
            assert_eq!(galley.rows.len(), 1);
            let short = elided(&painter, "main.rs", font, egui::Color32::WHITE, 120.0);
            assert!(!short.elided);
            checked = true;
        });
        out.textures_delta.clear();
        assert!(checked);
    }
}

#[cfg(test)]
mod island_tests {
    use super::*;
    use nodalia_theme::Accent;

    /// A row wider than its island once stretched the island's surface over the gap and into the
    /// editor next to it (the sidebar's nine panel icons did, with GitLab and the assistant added).
    /// The surface stays at its rectangle and the content is clipped to it.
    #[test]
    fn an_island_never_grows_with_content_wider_than_itself() {
        let look = Look::new(Mode::Dark.palette_with(Accent::Codigo));
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(8.0, 40.0), vec2(280.0, 300.0));
        let marker = Color32::from_rgb(1, 2, 3);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            island(ui, &look, rect, "wide", |ui| {
                ui.horizontal(|ui| {
                    for _ in 0..12 {
                        ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                    }
                });
                // Something drawn far past the edge, to see what the island does to it.
                let wide = Rect::from_min_size(rect.min, vec2(2000.0, 10.0));
                ui.painter().rect_filled(wide, 0.0, marker);
            });
        });
        out.textures_delta.clear();
        let right = rect.right();
        let surface = color(look.palette.surface_panel);
        let (mut saw_marker, mut saw_surface) = (false, false);
        for shape in &out.shapes {
            let egui::epaint::Shape::Rect(r) = &shape.shape else {
                continue;
            };
            if r.fill == marker {
                saw_marker = true;
                assert!(
                    shape.clip_rect.right() <= right + 0.5,
                    "not clipped: {}",
                    shape.clip_rect
                );
            }
            if r.fill == surface {
                saw_surface = true;
                assert!(
                    r.rect.right() <= right + 0.5,
                    "the surface grew to {}",
                    r.rect
                );
            }
        }
        assert!(saw_marker && saw_surface);
    }
}
