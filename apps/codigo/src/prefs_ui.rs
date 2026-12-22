// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Preferences window: a list of categories, a search that looks through every setting, and a
//! page of settings for each category. Every change is applied and saved as it is made.

use codigo_engine::settings::{
    Appearance, AutoSave, CursorStyle, IndentStyle, NewLines, Settings, MAX_FONT_SIZE,
    MAX_LINE_HEIGHT, MAX_RECENT, MAX_SCROLLBACK, MAX_UI_SCALE, MAX_WHEEL_SPEED, MIN_FONT_SIZE,
    MIN_LINE_HEIGHT, MIN_RECENT, MIN_SCROLLBACK, MIN_UI_SCALE, MIN_WHEEL_SPEED,
};
use codigo_engine::theme::{self, Colors, Rgb, Slot};
use codigo_syntax::Scope;
use egui::{Align, Color32, CornerRadius, FontId, Layout, RichText, Sense, Stroke, Ui};
use nodalia_theme::creator::{self as cr, Look};
use nodalia_theme::font_size;
use nodalia_theme::for_egui::color;

use crate::app::App;
use crate::fonts::Family;
use crate::i18n::{self, tr, trf, Lang};
use crate::overlays::{heading, modal, Overlay, Shown};
use crate::syntax_theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Appearance,
    Colors,
    Editor,
    Files,
    Terminal,
    Accounts,
    Tools,
    Advanced,
}

impl Page {
    const ALL: [Page; 8] = [
        Page::Appearance,
        Page::Colors,
        Page::Accounts,
        Page::Advanced,
        Page::Editor,
        Page::Files,
        Page::Terminal,
        Page::Tools,
    ];

    /// The heading the page is listed under, the same two in every app of the suite.
    fn group(self) -> &'static str {
        match self {
            Page::Appearance | Page::Colors | Page::Accounts | Page::Advanced => tr("Interface"),
            Page::Editor | Page::Files | Page::Terminal | Page::Tools => tr("Development"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Page::Appearance => tr("Appearance"),
            Page::Colors => tr("Colour theme"),
            Page::Editor => tr("Editor"),
            Page::Files => tr("Files and saving"),
            Page::Terminal => tr("Terminal"),
            Page::Accounts => tr("Accounts"),
            Page::Tools => tr("Tools and assistant"),
            Page::Advanced => tr("Advanced"),
        }
    }
}

/// What the window remembers while it is open.
pub struct PrefsState {
    page: Page,
    query: String,
    /// The zoom being dragged; it is applied when the slider is let go.
    zoom: f32,
    font_open: bool,
    font_query: String,
    mono_only: bool,
    rulers: String,
    /// The GitLab server being typed; it is used when the person says so.
    gitlab_host: String,
    reset_armed: bool,
    /// A change is waiting to be written to disk (a slider or colour picker is still held).
    dirty: bool,
}

impl PrefsState {
    pub fn new(app: &mut App) -> PrefsState {
        app.scan_fonts();
        PrefsState {
            page: Page::Appearance,
            query: String::new(),
            zoom: app.settings.ui_scale,
            font_open: false,
            font_query: String::new(),
            mono_only: true,
            rulers: rulers_text(&app.settings.rulers),
            gitlab_host: app.settings.gitlab_host.clone(),
            reset_armed: false,
            dirty: false,
        }
    }
}

/// Width of the list of pages.
const SIDEBAR_WIDTH: f32 = 220.0;
/// Height of the line of text in a field.
const FIELD_LINE: f32 = 20.0;

/// A small heading in capitals: a group of pages or of settings.
fn caption(ui: &mut Ui, look: &Look, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .font(nodalia_theme::engineering::caption())
            .color(color(look.palette.text_tertiary)),
    );
}

fn rulers_text(rulers: &[u16]) -> String {
    rulers
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The columns a text names: numbers separated by commas or spaces, the rest ignored.
fn parse_rulers(text: &str) -> Vec<u16> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse::<u16>().ok())
        .collect()
}

enum Action {
    Close,
    OpenAssistant,
    ShowGitHub,
    ShowGitLab,
    UseGitlabHost,
    ResetAll,
    ImportTheme,
}

pub fn overlay(ctx: &egui::Context, app: &mut App, look: &Look, mut st: Box<PrefsState>) -> Shown {
    let mut changed = false;
    let mut action: Option<Action> = None;
    // The size every Preferences window of the Engineering suite has.
    let screen = ctx.content_rect();
    let height = (screen.height() - 190.0).clamp(280.0, 520.0);
    let width = (screen.width() - 80.0).clamp(560.0, 860.0);
    let closed = modal(ctx, look, "preferences", width, false, |ui| {
        if heading(ui, look, tr("Preferences"), "prefs") {
            action = Some(Action::Close);
        }
        ui.add_space(6.0);
        let accounts = Accounts {
            github: app.gh.user.as_ref().map(|u| u.login.clone()),
            gitlab: app.gl.user.as_ref().map(|u| u.username.clone()),
            gitlab_host: app.gl.host.clone(),
        };
        let fonts = app.fonts.as_deref();
        let settings = &mut app.settings;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(SIDEBAR_WIDTH, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.scope(|ui| {
                        // One line high: the field centres nothing taller than its text.
                        ui.spacing_mut().interact_size.y = FIELD_LINE;
                        cr::search_field(
                            ui,
                            look,
                            &mut st.query,
                            tr("Search settings"),
                            SIDEBAR_WIDTH,
                        );
                    });
                    let searching = !st.query.trim().is_empty();
                    let mut group = "";
                    for page in Page::ALL {
                        if page.group() != group {
                            group = page.group();
                            ui.add_space(8.0);
                            caption(ui, look, group);
                            ui.add_space(2.0);
                        }
                        let selected = !searching && st.page == page;
                        if cr::nav_row(ui, look, page.label(), selected, false).clicked() {
                            st.page = page;
                            st.query.clear();
                        }
                    }
                },
            );
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_height(height);
                    egui::ScrollArea::vertical()
                        .id_salt("prefs-scroll")
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let mut env = Env {
                                look,
                                s: settings,
                                fonts,
                                st: &mut st,
                                accounts: &accounts,
                                changed: false,
                                action: None,
                            };
                            pages(ui, &mut env);
                            changed |= env.changed;
                            if let Some(a) = env.action {
                                action = Some(a);
                            }
                        });
                },
            );
        });
    });
    if changed {
        st.dirty = true;
    }
    // A slider or a colour picker still being dragged saves once it is let go.
    if st.dirty && !ctx.input(|i| i.pointer.any_down()) {
        app.save_settings();
        st.dirty = false;
    }
    match action {
        Some(Action::OpenAssistant) => {
            crate::ai_ui::open_settings(app);
            return (Overlay::None, true);
        }
        Some(Action::ShowGitHub) => {
            app.save_settings();
            crate::github_ui::show(app);
            return (Overlay::None, true);
        }
        Some(Action::ShowGitLab) => {
            app.save_settings();
            crate::gitlab_ui::show(app);
            return (Overlay::None, true);
        }
        Some(Action::UseGitlabHost) => {
            let host = st.gitlab_host.trim().to_lowercase();
            if codigo_gitlab::valid_host(&host) {
                app.settings.gitlab_host = host;
                app.save_settings();
                crate::gitlab_ui::use_host(app);
            } else {
                app.toast(tr("That is not a server address such as gitlab.com."));
            }
        }
        Some(Action::ImportTheme) => {
            crate::dialogs::request(
                app,
                crate::dialogs::Request::new(crate::dialogs::Purpose::ImportTheme),
            );
        }
        Some(Action::ResetAll) => {
            let recent = std::mem::take(&mut app.settings.recent_projects);
            app.settings = Settings {
                recent_projects: recent,
                ..Settings::default()
            };
            i18n::set(Lang::from_setting(&app.settings.language));
            st.zoom = app.settings.ui_scale;
            st.rulers = rulers_text(&app.settings.rulers);
            st.gitlab_host = app.settings.gitlab_host.clone();
            st.reset_armed = false;
            app.save_settings();
            crate::gitlab_ui::use_host(app);
        }
        Some(Action::Close) => {
            app.save_settings();
            return (Overlay::None, true);
        }
        None => {}
    }
    if closed {
        app.save_settings();
        (Overlay::None, true)
    } else {
        (Overlay::Preferences(st), false)
    }
}

/// Who is signed in, for the Accounts page.
struct Accounts {
    github: Option<String>,
    gitlab: Option<String>,
    gitlab_host: String,
}

/// Everything a page needs to draw and change settings.
struct Env<'a> {
    look: &'a Look,
    s: &'a mut Settings,
    fonts: Option<&'a [Family]>,
    st: &'a mut PrefsState,
    accounts: &'a Accounts,
    changed: bool,
    action: Option<Action>,
}

/// What is being drawn: the search words, the headings still waiting for their first row, and how
/// many rows were drawn, so a search that finds nothing can say so.
struct Cx {
    query: String,
    title: Option<&'static str>,
    section: Option<&'static str>,
    drawn: usize,
}

impl Cx {
    fn wants(&self, label: &str, hint: &str) -> bool {
        self.query.is_empty()
            || label.to_lowercase().contains(&self.query)
            || hint.to_lowercase().contains(&self.query)
    }

    /// Draw the headings that were waiting, now that a row is going to follow them.
    fn flush(&mut self, ui: &mut Ui, look: &Look) {
        let p = &look.palette;
        if let Some(title) = self.title.take() {
            ui.label(
                RichText::new(title)
                    .font(nodalia_theme::engineering::panel_title())
                    .color(color(p.text_primary)),
            );
        }
        if let Some(section) = self.section.take() {
            ui.add_space(14.0);
            caption(ui, look, section);
            ui.add_space(4.0);
        }
        self.drawn += 1;
    }
}

fn pages(ui: &mut Ui, env: &mut Env) {
    let query = env.st.query.trim().to_lowercase();
    let searching = !query.is_empty();
    let mut cx = Cx {
        query,
        title: None,
        section: None,
        drawn: 0,
    };
    let list: Vec<Page> = if searching {
        Page::ALL.to_vec()
    } else {
        vec![env.st.page]
    };
    for page in list {
        cx.title = Some(page.label());
        if !searching {
            // A page shows its own name at once, even before its first row.
            cx.flush(ui, env.look);
            cx.drawn = 0;
        }
        cx.section = None;
        match page {
            Page::Appearance => appearance(ui, env, &mut cx),
            Page::Colors => colors(ui, env, &mut cx),
            Page::Editor => editor(ui, env, &mut cx),
            Page::Files => files(ui, env, &mut cx),
            Page::Terminal => terminal(ui, env, &mut cx),
            Page::Accounts => accounts(ui, env, &mut cx),
            Page::Tools => tools(ui, env, &mut cx),
            Page::Advanced => advanced(ui, env, &mut cx),
        }
        cx.title = None;
    }
    if searching && cx.drawn == 0 {
        ui.add_space(20.0);
        ui.label(
            RichText::new(trf("No settings match “{}”.", &[env.st.query.trim()]))
                .color(color(env.look.palette.text_secondary)),
        );
    }
}

fn section(cx: &mut Cx, title: &'static str) {
    cx.section = Some(tr(title));
}

/// One setting: its name and a line saying what it does on the left, its control on the right.
/// Returns whether the control changed something.
fn row(
    cx: &mut Cx,
    ui: &mut Ui,
    look: &Look,
    label: &'static str,
    hint: &'static str,
    add: impl FnOnce(&mut Ui) -> bool,
) -> bool {
    let (label, hint) = (tr(label), tr(hint));
    if !cx.wants(label, hint) {
        return false;
    }
    cx.flush(ui, look);
    let p = &look.palette;
    ui.add_space(6.0);
    // The text is measured first, so the label and the control share the row's middle. It wraps
    // before the control, whose width is the one it had in the last frame.
    let width = ui.available_width();
    let id = ui.scope_id().with(("setting", label));
    let taken: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
    let wrap = (width * 0.55).min(width - taken - 16.0).max(80.0);
    let text = |ui: &Ui, text: &str, size: f32, ink| {
        let font = egui::FontId::proportional(size);
        ui.painter().layout(text.to_owned(), font, color(ink), wrap)
    };
    let title = text(ui, label, font_size::BODY, p.text_primary);
    let note = (!hint.is_empty()).then(|| text(ui, hint, font_size::BODY - 1.0, p.text_tertiary));
    let words = title.size().y + note.as_ref().map_or(0.0, |n| n.size().y + 6.0);
    let height = words.max(32.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    let mut at = egui::pos2(rect.left(), rect.center().y - words / 2.0);
    let below = title.size().y + 6.0;
    ui.painter().galley(at, title, color(p.text_primary));
    if let Some(note) = note {
        at.y += below;
        ui.painter().galley(at, note, color(p.text_tertiary));
    }
    let control = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.with_min_x(rect.left() + 80.0))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            let changed = add(ui);
            (changed, rect.right() - ui.min_rect().left())
        },
    );
    let (changed, used) = control.inner;
    if (used - taken).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, used));
        ui.ctx().request_repaint();
    }
    ui.add_space(8.0);
    let y = ui.cursor().top();
    ui.painter().hline(
        ui.min_rect().x_range(),
        y,
        Stroke::new(1.0, color(p.border_subtle)),
    );
    changed
}

/// A block that spans the page, such as a grid of themes. `words` are extra things a search for
/// it should find.
fn block(
    cx: &mut Cx,
    ui: &mut Ui,
    look: &Look,
    label: &'static str,
    words: &'static str,
    add: impl FnOnce(&mut Ui) -> bool,
) -> bool {
    let (label, words) = (tr(label), tr(words));
    if !cx.wants(label, words) {
        return false;
    }
    cx.flush(ui, look);
    ui.add_space(8.0);
    add(ui)
}

/// Buttons that pick one of several values.
fn choice<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    // The row lays out right to left, so the options go in backwards to read in order.
    for (v, label) in options.iter().rev() {
        if ui.selectable_label(*value == *v, *label).clicked() && *value != *v {
            *value = *v;
            changed = true;
        }
    }
    changed
}

fn switch(ui: &mut Ui, value: &mut bool) -> bool {
    ui.checkbox(value, "").changed()
}

fn text_field(ui: &mut Ui, look: &Look, text: &mut String, hint: &str, width: f32) -> bool {
    // A box of its own height: in the middle of a row the frame would take the whole of it.
    let size = egui::vec2(width + 18.0, FIELD_LINE + 10.0);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().interact_size.y = FIELD_LINE;
        cr::field_frame(look)
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .frame(egui::Frame::NONE)
                        .hint_text(hint)
                        .align(egui::Align2::LEFT_CENTER)
                        .desired_width(width),
                )
                .changed()
            })
            .inner
    })
    .inner
}

fn slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) -> egui::Response {
    ui.add(
        nodalia_theme::slider::Slider::new(value, range)
            .suffix(suffix.to_owned())
            .max_decimals(2),
    )
}

// --- Appearance -----------------------------------------------------------------------------

fn appearance(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    let s = &mut *env.s;
    env.changed |= row(
        cx,
        ui,
        look,
        "Window theme",
        "Follow the system, or always light or dark.",
        |ui| {
            choice(
                ui,
                &mut s.appearance,
                &[
                    (Appearance::System, tr("System")),
                    (Appearance::Light, tr("Light")),
                    (Appearance::Dark, tr("Dark")),
                ],
            )
        },
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Language",
        "The language of the interface.",
        |ui| {
            // `auto` follows the system; a code a later version no longer has does too.
            let mut code: &'static str =
                i18n::Lang::from_code(&s.language).map_or("auto", i18n::Lang::code);
            let before = code;
            let selected = if code == "auto" {
                tr("System")
            } else {
                i18n::Lang::from_code(code).map_or("", |l| l.info().name)
            };
            egui::ComboBox::from_id_salt("interface-language")
                .selected_text(selected)
                .width(180.0)
                .height(420.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut code, "auto", tr("System"));
                    for l in i18n::LANGUAGES {
                        ui.selectable_value(&mut code, l.code, l.name);
                    }
                });
            let changed = code != before;
            if changed {
                i18n::set(Lang::from_setting(code));
                s.language = code.to_owned();
            }
            changed
        },
    );
    let st = &mut *env.st;
    let mut zoom_applied = false;
    env.changed |= row(
        cx,
        ui,
        look,
        "Interface zoom",
        "Makes the whole window bigger or smaller.",
        |ui| {
            let r = ui.add(
                nodalia_theme::slider::Slider::new(&mut st.zoom, MIN_UI_SCALE..=MAX_UI_SCALE)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|t| {
                        t.trim()
                            .trim_end_matches('%')
                            .parse::<f64>()
                            .ok()
                            .map(|v| v / 100.0)
                    }),
            );
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                zoom_applied = true;
            }
            zoom_applied
        },
    );
    if zoom_applied {
        s.ui_scale = st.zoom;
    }
    env.changed |= row(
        cx,
        ui,
        look,
        "High contrast",
        "Stronger borders and text, for easier reading.",
        |ui| switch(ui, &mut s.high_contrast),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Reduce motion",
        "Turns the animations off.",
        |ui| switch(ui, &mut s.reduced_motion),
    );
    if crate::chrome::NDL_CONTROLS_POSSIBLE {
        env.changed |= row(
            cx,
            ui,
            look,
            "Use the desktop's own window buttons",
            "Instead of the round Nodalia ones. Takes effect when Código restarts.",
            |ui| switch(ui, &mut s.native_window_controls),
        );
    }
}

// --- Colours --------------------------------------------------------------------------------

fn c32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

fn slot_label(slot: Slot) -> &'static str {
    match slot {
        Slot::Background => tr("Background"),
        Slot::Text => tr("Text"),
        Slot::LineNumbers => tr("Line numbers"),
        Slot::Selection => tr("Selection"),
        Slot::Cursor => tr("Cursor"),
        Slot::ActiveLine => tr("Current line"),
        Slot::Syntax(scope) => match scope {
            Scope::Keyword => tr("Keywords"),
            Scope::Control => tr("Control flow"),
            Scope::Operator => tr("Operators"),
            Scope::Punctuation => tr("Punctuation"),
            Scope::Bracket => tr("Brackets"),
            Scope::String => tr("Strings"),
            Scope::Escape => tr("Escape sequences"),
            Scope::Number => tr("Numbers"),
            Scope::Constant => tr("Constants"),
            Scope::Boolean => tr("Booleans"),
            Scope::Comment => tr("Comments"),
            Scope::DocComment => tr("Documentation comments"),
            Scope::Function => tr("Functions"),
            Scope::Method => tr("Methods"),
            Scope::Macro => tr("Macros"),
            Scope::Type => tr("Types"),
            Scope::BuiltinType => tr("Built-in types"),
            Scope::Variable => tr("Variables"),
            Scope::Parameter => tr("Parameters"),
            Scope::Property => tr("Properties"),
            Scope::Attribute => tr("Attributes"),
            Scope::Namespace => tr("Namespaces"),
            Scope::Label => tr("Labels"),
            Scope::Tag => tr("Tags"),
            Scope::Heading => tr("Headings"),
            Scope::Emphasis => tr("Emphasis"),
            Scope::Link => tr("Links"),
            Scope::Literal => tr("Other literals"),
        },
    }
}

fn colors(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    section(cx, "Preview");
    {
        let current = syntax_theme::editor_colors(env.s, &look.palette);
        let (size, line_height) = (env.s.font_size, env.s.line_height);
        let style = env.s.cursor_style;
        block(cx, ui, look, "Preview", "", |ui| {
            preview(ui, look, &current, size, line_height, style);
            false
        });
    }
    section(cx, "Theme");
    {
        let s = &mut *env.s;
        env.changed |= block(
            cx,
            ui,
            look,
            "Colour theme",
            "dracula nord solarized monokai one dark gruvbox",
            |ui| theme_cards(ui, look, s),
        );
    }
    section(cx, "Editor colours");
    for slot in Slot::all().take_while(|s| !matches!(s, Slot::Syntax(_))) {
        env.changed |= slot_row(ui, env, cx, slot);
    }
    section(cx, "Code colours");
    for slot in Slot::all().filter(|s| matches!(s, Slot::Syntax(_))) {
        env.changed |= slot_row(ui, env, cx, slot);
    }
    section(cx, "Import");
    let look = env.look;
    {
        let action = &mut env.action;
        row(
            cx,
            ui,
            look,
            "Import a VS Code theme…",
            "Reads a theme file (.json) and uses its colours for the editor.",
            |ui| {
                if cr::secondary_button(ui, look, tr("Choose a file…"), true).clicked() {
                    *action = Some(Action::ImportTheme);
                }
                false
            },
        );
    }
    section(cx, "Reset");
    let any = !env.s.color_overrides.is_empty();
    let s = &mut *env.s;
    env.changed |= row(
        cx,
        ui,
        look,
        "Reset colours",
        "Goes back to the colours of the theme.",
        |ui| {
            if cr::secondary_button(ui, look, tr("Reset colours"), any).clicked() {
                s.color_overrides.clear();
                true
            } else {
                false
            }
        },
    );
}

/// One colour of the editor, with a swatch to change it and a button to take the change back.
fn slot_row(ui: &mut Ui, env: &mut Env, cx: &mut Cx, slot: Slot) -> bool {
    let look = env.look;
    let current = syntax_theme::editor_colors(env.s, &look.palette).get(slot);
    let key = slot.key();
    let overridden = env.s.color_overrides.contains_key(&key);
    let label = slot_label(slot);
    let s = &mut *env.s;
    // The rows are written out with their own label, so one function serves them all.
    let (label_text, hint) = (label, "");
    if !cx.wants(label_text, hint) {
        return false;
    }
    cx.flush(ui, look);
    let mut changed = false;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let mut rgb = [current.0, current.1, current.2];
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            s.color_overrides
                .insert(key.clone(), Rgb(rgb[0], rgb[1], rgb[2]).hex());
            changed = true;
        }
        ui.label(RichText::new(label).color(color(look.palette.text_primary)));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if overridden && cr::secondary_button(ui, look, tr("Reset"), true).clicked() {
                s.color_overrides.remove(&key);
                changed = true;
            }
            ui.label(
                RichText::new(current.hex())
                    .monospace()
                    .size(font_size::BODY - 1.0)
                    .color(color(look.palette.text_tertiary)),
            );
        });
    });
    changed
}

/// The grid of themes. Picking a dark or light theme also moves the window to match.
fn theme_cards(ui: &mut Ui, look: &Look, s: &mut Settings) -> bool {
    let p = &look.palette;
    let mut changed = false;
    let mut entries: Vec<(&str, &str, Colors, Option<bool>)> = vec![(
        theme::NODALIA,
        "Nodalia",
        syntax_theme::nodalia_colors(p),
        None,
    )];
    for preset in theme::PRESETS {
        entries.push((preset.id, preset.name, preset.colors(), Some(preset.dark)));
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
        for (id, name, colors, dark) in entries {
            let selected = s.color_theme == id;
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(150.0, 98.0), Sense::click());
            let painter = ui.painter();
            let radius = CornerRadius::same(8);
            painter.rect_filled(rect, radius, c32(colors.get(Slot::Background)));
            let stroke = if selected {
                Stroke::new(2.0, color(p.accent_default))
            } else if resp.hovered() {
                Stroke::new(1.5, color(p.text_secondary))
            } else {
                Stroke::new(1.0, color(p.border_default))
            };
            painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
            // A few strokes in the theme's own colours stand for code.
            let lines: [(f32, f32, Scope); 4] = [
                (0.0, 46.0, Scope::Keyword),
                (14.0, 70.0, Scope::Function),
                (14.0, 54.0, Scope::String),
                (0.0, 30.0, Scope::Comment),
            ];
            for (i, (indent, width, scope)) in lines.into_iter().enumerate() {
                let y = rect.top() + 14.0 + i as f32 * 12.0;
                let line = egui::Rect::from_min_size(
                    egui::pos2(rect.left() + 12.0 + indent, y),
                    egui::vec2(width, 5.0),
                );
                painter.rect_filled(line, CornerRadius::same(2), c32(colors.scope(scope)));
            }
            painter.text(
                egui::pos2(rect.left() + 12.0, rect.bottom() - 10.0),
                egui::Align2::LEFT_BOTTOM,
                name,
                FontId::proportional(font_size::BODY - 1.0),
                c32(colors.get(Slot::Text)),
            );
            if resp.clicked() && !selected {
                s.color_theme = id.to_owned();
                // The overrides were made for the old theme; they would only recolour the new one.
                s.color_overrides.clear();
                if let Some(dark) = dark {
                    s.appearance = if dark {
                        Appearance::Dark
                    } else {
                        Appearance::Light
                    };
                }
                changed = true;
            }
        }
    });
    changed
}

/// A few lines of code drawn the way the editor draws them.
fn preview(
    ui: &mut Ui,
    look: &Look,
    colors: &Colors,
    size: f32,
    line_height: f32,
    style: CursorStyle,
) {
    type Tokens = Vec<(&'static str, Option<Scope>)>;
    let lines: Vec<Tokens> = vec![
        vec![("// Greets the world", Some(Scope::Comment))],
        vec![
            ("fn", Some(Scope::Keyword)),
            (" ", None),
            ("main", Some(Scope::Function)),
            ("()", Some(Scope::Punctuation)),
            (" {", Some(Scope::Punctuation)),
        ],
        vec![
            ("    ", None),
            ("let", Some(Scope::Keyword)),
            (" total", Some(Scope::Variable)),
            (": ", Some(Scope::Punctuation)),
            ("usize", Some(Scope::BuiltinType)),
            (" = ", Some(Scope::Operator)),
            ("42", Some(Scope::Number)),
            (";", Some(Scope::Punctuation)),
        ],
        vec![
            ("    ", None),
            ("println!", Some(Scope::Macro)),
            ("(", Some(Scope::Bracket)),
            ("\"Hello, {}!\"", Some(Scope::String)),
            (", total", None),
            (")", Some(Scope::Bracket)),
            (";", Some(Scope::Punctuation)),
        ],
        vec![("}", Some(Scope::Punctuation))],
    ];
    let row_h = (size * line_height).max(12.0);
    let pad = 10.0;
    let gutter = 34.0;
    let height = pad * 2.0 + row_h * lines.len() as f32;
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        CornerRadius::same(8),
        c32(colors.get(Slot::Background)),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, color(look.palette.border_default)),
        egui::StrokeKind::Inside,
    );
    let font = FontId::monospace(size);
    for (i, tokens) in lines.iter().enumerate() {
        let y = rect.top() + pad + i as f32 * row_h;
        let band = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 1.0, y),
            egui::vec2(rect.width() - 2.0, row_h),
        );
        if i == 2 {
            painter.rect_filled(band, CornerRadius::ZERO, c32(colors.get(Slot::ActiveLine)));
        }
        painter.text(
            egui::pos2(rect.left() + gutter - 8.0, y + row_h / 2.0),
            egui::Align2::RIGHT_CENTER,
            (i + 1).to_string(),
            FontId::monospace((size - 1.0).max(8.0)),
            c32(colors.get(Slot::LineNumbers)),
        );
        let mut job = egui::text::LayoutJob::default();
        for (text, scope) in tokens {
            let ink = scope.map_or_else(|| colors.get(Slot::Text), |s| colors.scope(s));
            job.append(
                text,
                0.0,
                egui::TextFormat {
                    font_id: font.clone(),
                    color: c32(ink),
                    italics: scope.is_some_and(theme::italic),
                    ..Default::default()
                },
            );
        }
        let galley = painter.layout_job(job);
        let origin = egui::pos2(rect.left() + gutter, y + (row_h - galley.size().y) / 2.0);
        let end = origin.x + galley.size().x;
        if i == 2 {
            // The selection covers the number, and the cursor sits after it.
            let sel = egui::Rect::from_min_size(
                egui::pos2(origin.x + galley.size().x * 0.62, y + 1.0),
                egui::vec2(galley.size().x * 0.1, row_h - 2.0),
            );
            painter.rect_filled(sel, CornerRadius::ZERO, c32(colors.get(Slot::Selection)));
        }
        painter.galley(origin, galley, c32(colors.get(Slot::Text)));
        if i == 2 {
            let cursor = c32(colors.get(Slot::Cursor));
            let cw = size * 0.6;
            let r = match style {
                CursorStyle::Line => egui::Rect::from_min_size(
                    egui::pos2(end, y + 2.0),
                    egui::vec2(2.0, row_h - 4.0),
                ),
                CursorStyle::Block => {
                    egui::Rect::from_min_size(egui::pos2(end, y + 2.0), egui::vec2(cw, row_h - 4.0))
                }
                CursorStyle::Underline => {
                    egui::Rect::from_min_size(egui::pos2(end, y + row_h - 4.0), egui::vec2(cw, 2.0))
                }
            };
            painter.rect_filled(r, CornerRadius::ZERO, cursor);
        }
    }
}

// --- Editor ---------------------------------------------------------------------------------

fn editor(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    section(cx, "Font");
    font_row(ui, env, cx);
    let s = &mut *env.s;
    env.changed |= row(
        cx,
        ui,
        look,
        "Font size",
        "The size of the code, in points.",
        |ui| slider(ui, &mut s.font_size, MIN_FONT_SIZE..=MAX_FONT_SIZE, " pt").changed(),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Line height",
        "How much room each line takes, as a multiple of the font size.",
        |ui| {
            slider(
                ui,
                &mut s.line_height,
                MIN_LINE_HEIGHT..=MAX_LINE_HEIGHT,
                "×",
            )
            .changed()
        },
    );
    {
        let current = syntax_theme::editor_colors(s, &look.palette);
        let (size, lh, style) = (s.font_size, s.line_height, s.cursor_style);
        block(cx, ui, look, "Preview", "font sample", |ui| {
            preview(ui, look, &current, size, lh, style);
            false
        });
    }

    section(cx, "Cursor");
    env.changed |= row(cx, ui, look, "Cursor style", "", |ui| {
        choice(
            ui,
            &mut s.cursor_style,
            &[
                (CursorStyle::Line, tr("Line")),
                (CursorStyle::Block, tr("Block")),
                (CursorStyle::Underline, tr("Underline")),
            ],
        )
    });
    env.changed |= row(cx, ui, look, "Blinking cursor", "", |ui| {
        switch(ui, &mut s.cursor_blink)
    });

    section(cx, "Display");
    env.changed |= row(cx, ui, look, "Line numbers", "", |ui| {
        switch(ui, &mut s.line_numbers)
    });
    env.changed |= row(cx, ui, look, "Highlight the current line", "", |ui| {
        switch(ui, &mut s.highlight_active_line)
    });
    env.changed |= row(
        cx,
        ui,
        look,
        "Word wrap",
        "Long lines continue on the next row instead of scrolling sideways.",
        |ui| switch(ui, &mut s.word_wrap),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Show whitespace",
        "Spaces and tabs as dots and arrows.",
        |ui| switch(ui, &mut s.show_whitespace),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Show the minimap",
        "An overview of the whole file beside the editor.",
        |ui| switch(ui, &mut s.minimap),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Code folding",
        "Chevrons in the gutter to collapse blocks of code.",
        |ui| switch(ui, &mut s.code_folding),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Sticky scroll",
        "Keep the lines that open the blocks you are inside pinned to the top.",
        |ui| switch(ui, &mut s.sticky_scroll),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Match brackets",
        "Mark the bracket beside the cursor and the one it pairs with.",
        |ui| switch(ui, &mut s.bracket_matching),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Highlight occurrences",
        "Shade the other places the word under the cursor appears.",
        |ui| switch(ui, &mut s.highlight_occurrences),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Indent guides",
        "Thin vertical lines at each level of indentation.",
        |ui| switch(ui, &mut s.indent_guides),
    );
    {
        let st = &mut *env.st;
        let mut edited = false;
        env.changed |= row(
            cx,
            ui,
            look,
            "Rulers",
            "Columns where a thin line is drawn, such as 80, 100.",
            |ui| {
                if text_field(ui, look, &mut st.rulers, "80, 100", 140.0) {
                    s.rulers = parse_rulers(&st.rulers);
                    edited = true;
                }
                edited
            },
        );
    }
    env.changed |= row(
        cx,
        ui,
        look,
        "Show who changed the line",
        "Who last changed the line the cursor is on, at the end of the line.",
        |ui| switch(ui, &mut s.blame),
    );

    section(cx, "Typing");
    env.changed |= row(
        cx,
        ui,
        look,
        "Close brackets and quotes automatically",
        "",
        |ui| switch(ui, &mut s.auto_close_pairs),
    );
    env.changed |= row(cx, ui, look, "Indentation of new files", "", |ui| {
        choice(
            ui,
            &mut s.indent_style,
            &[
                (IndentStyle::Language, tr("By language")),
                (IndentStyle::Spaces, tr("Spaces")),
                (IndentStyle::Tabs, tr("Tabs")),
            ],
        )
    });
    if s.indent_style == IndentStyle::Spaces {
        env.changed |= row(cx, ui, look, "Spaces per level", "", |ui| {
            choice(
                ui,
                &mut s.indent_size,
                &[(2, "2"), (3, "3"), (4, "4"), (8, "8")],
            )
        });
    }
    env.changed |= row(cx, ui, look, "Width of a tab", "", |ui| {
        choice(
            ui,
            &mut s.tab_width,
            &[
                (0, tr("By language")),
                (2, "2"),
                (3, "3"),
                (4, "4"),
                (8, "8"),
            ],
        )
    });

    section(cx, "Suggestions");
    env.changed |= row(cx, ui, look, "Suggest while typing", "", |ui| {
        switch(ui, &mut s.suggest_while_typing)
    });
    if s.suggest_while_typing {
        env.changed |= row(cx, ui, look, "Letters before suggesting", "", |ui| {
            choice(
                ui,
                &mut s.suggest_after,
                &[(1, "1"), (2, "2"), (3, "3"), (4, "4"), (5, "5")],
            )
        });
    }
    env.changed |= row(cx, ui, look, "Accept suggestions with Enter", "", |ui| {
        switch(ui, &mut s.suggest_enter)
    });

    section(cx, "Scrolling");
    env.changed |= row(cx, ui, look, "Scroll past the end of the file", "", |ui| {
        switch(ui, &mut s.scroll_past_end)
    });
    env.changed |= row(cx, ui, look, "Wheel speed", "", |ui| {
        slider(
            ui,
            &mut s.wheel_speed,
            MIN_WHEEL_SPEED..=MAX_WHEEL_SPEED,
            "×",
        )
        .changed()
    });
}

/// The code font: the one in use, and a list of the installed ones to pick from.
fn font_row(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    let current = if env.s.font_family.is_empty() {
        tr("Built-in").to_owned()
    } else {
        env.s.font_family.clone()
    };
    let st = &mut *env.st;
    let open = st.font_open;
    let mut toggle = false;
    row(
        cx,
        ui,
        look,
        "Code font",
        "Any font installed on this computer. Fixed-width ones are the best for code.",
        |ui| {
            let label = format!("{current}  ▾");
            toggle = cr::secondary_button(ui, look, &label, true).clicked();
            false
        },
    );
    if toggle {
        st.font_open = !open;
    }
    if !st.font_open
        || !cx.wants(
            tr("Code font"),
            tr("Any font installed on this computer. Fixed-width ones are the best for code."),
        )
    {
        return;
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        cr::search_field(ui, look, &mut st.font_query, tr("Search fonts"), 240.0);
        ui.checkbox(&mut st.mono_only, tr("Fixed-width only"));
        if !env.s.font_family.is_empty()
            && cr::secondary_button(ui, look, tr("Use the built-in font"), true).clicked()
        {
            env.s.font_family.clear();
            env.changed = true;
        }
    });
    ui.add_space(4.0);
    let Some(fonts) = env.fonts else {
        ui.label(
            RichText::new(tr("Looking for the installed fonts…"))
                .color(color(look.palette.text_secondary)),
        );
        return;
    };
    let q = st.font_query.trim().to_lowercase();
    let shown: Vec<&Family> = fonts
        .iter()
        .filter(|f| {
            (!st.mono_only || f.mono) && (q.is_empty() || f.name.to_lowercase().contains(&q))
        })
        .collect();
    if shown.is_empty() {
        ui.label(RichText::new(tr("No font matches.")).color(color(look.palette.text_secondary)));
        return;
    }
    cr::field_frame(look).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::vertical()
            .id_salt("prefs-fonts")
            .max_height(220.0)
            .show_rows(ui, 26.0, shown.len(), |ui, range| {
                for family in shown.get(range).into_iter().flatten() {
                    let selected = env.s.font_family == family.name;
                    let resp = ui.selectable_label(selected, family.name.as_str());
                    if resp.clicked() {
                        env.s.font_family = family.name.clone();
                        env.changed = true;
                    }
                }
            });
    });
}

// --- Files ----------------------------------------------------------------------------------

fn files(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    let s = &mut *env.s;
    section(cx, "Saving");
    env.changed |= row(
        cx,
        ui,
        look,
        "Auto save",
        "Saves changed files by itself.",
        |ui| {
            choice(
                ui,
                &mut s.auto_save,
                &[
                    (AutoSave::Off, tr("Off")),
                    (AutoSave::OnFocusLoss, tr("When the window loses focus")),
                    (AutoSave::AfterDelay, tr("After a delay")),
                ],
            )
        },
    );
    if s.auto_save == AutoSave::AfterDelay {
        let mut seconds = s.auto_save_delay_ms as f32 / 1000.0;
        env.changed |= row(
            cx,
            ui,
            look,
            "Auto save delay",
            "How long after the last edit.",
            |ui| {
                let r = slider(ui, &mut seconds, 0.2..=60.0, " s");
                if r.changed() {
                    s.auto_save_delay_ms = (seconds * 1000.0).round() as u64;
                }
                r.changed()
            },
        );
    }
    env.changed |= row(cx, ui, look, "Trim trailing whitespace on save", "", |ui| {
        switch(ui, &mut s.trim_trailing_whitespace_on_save)
    });
    env.changed |= row(cx, ui, look, "Insert a final newline on save", "", |ui| {
        switch(ui, &mut s.insert_final_newline_on_save)
    });
    env.changed |= row(cx, ui, look, "Line endings of new files", "", |ui| {
        choice(
            ui,
            &mut s.new_lines,
            &[
                (NewLines::Lf, "LF · Linux, macOS"),
                (NewLines::Crlf, "CRLF · Windows"),
            ],
        )
    });

    section(cx, "Explorer");
    env.changed |= row(cx, ui, look, "Show hidden files", "", |ui| {
        switch(ui, &mut s.show_hidden_files)
    });
    env.changed |= row(cx, ui, look, "Show the files Git ignores", "", |ui| {
        switch(ui, &mut s.show_ignored_files)
    });

    section(cx, "Recent folders");
    env.changed |= row(cx, ui, look, "Recent folders to remember", "", |ui| {
        let slider = ui.add(egui::Slider::new(
            &mut s.recent_limit,
            MIN_RECENT..=MAX_RECENT,
        ));
        // Only once it is let go: dragging past a small number must not forget folders.
        if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
            s.recent_projects.truncate(s.recent_limit);
        }
        slider.changed() || slider.drag_stopped()
    });
    let any = !s.recent_projects.is_empty();
    env.changed |= row(cx, ui, look, "Forget the recent folders", "", |ui| {
        let clicked = cr::secondary_button(ui, look, tr("Forget"), any).clicked();
        if clicked {
            s.recent_projects.clear();
        }
        clicked
    });
}

// --- Terminal -------------------------------------------------------------------------------

fn terminal(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    let s = &mut *env.s;
    section(cx, "Shell");
    env.changed |= row(
        cx,
        ui,
        look,
        "Shell program",
        "A path or a name such as fish or zsh. Empty uses your login shell.",
        |ui| text_field(ui, look, &mut s.terminal_shell, tr("Login shell"), 220.0),
    );
    section(cx, "Display");
    let mut own_size = s.terminal_font_size > 0.0;
    env.changed |= row(cx, ui, look, "Own text size for the terminal", "", |ui| {
        let changed = switch(ui, &mut own_size);
        if changed {
            s.terminal_font_size = if own_size { s.font_size } else { 0.0 };
        }
        changed
    });
    if own_size {
        env.changed |= row(cx, ui, look, "Font size", "", |ui| {
            slider(
                ui,
                &mut s.terminal_font_size,
                MIN_FONT_SIZE..=MAX_FONT_SIZE,
                " pt",
            )
            .changed()
        });
    }
    env.changed |= row(
        cx,
        ui,
        look,
        "Lines the terminal remembers",
        "For the terminals opened from now on.",
        |ui| {
            ui.add(
                egui::Slider::new(&mut s.terminal_scrollback, MIN_SCROLLBACK..=MAX_SCROLLBACK)
                    .logarithmic(true),
            )
            .changed()
        },
    );
}

// --- Tools ----------------------------------------------------------------------------------

fn accounts(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    let github = env.accounts.github.clone();
    let gitlab = env.accounts.gitlab.clone();
    let host = env.accounts.gitlab_host.clone();
    section(cx, "GitHub");
    let mut open = false;
    row(
        cx,
        ui,
        look,
        "GitHub account",
        "Pull requests, issues and cloning. The token is kept in the system's keyring.",
        |ui| {
            let label = match &github {
                Some(user) => trf("Signed in as {}", &[user]),
                None => tr("Sign in…").to_owned(),
            };
            open = cr::secondary_button(ui, look, &label, true).clicked();
            false
        },
    );
    if open {
        env.action = Some(Action::ShowGitHub);
    }
    section(cx, "GitLab");
    let mut open = false;
    row(
        cx,
        ui,
        look,
        "GitLab account",
        "Merge requests, issues and cloning. The token is kept in the system's keyring.",
        |ui| {
            let label = match &gitlab {
                Some(user) => trf("Signed in as {} on {}", &[user, &host]),
                None => tr("Sign in…").to_owned(),
            };
            open = cr::secondary_button(ui, look, &label, true).clicked();
            false
        },
    );
    if open {
        env.action = Some(Action::ShowGitLab);
    }
    let mut use_host = false;
    let typed = &mut env.st.gitlab_host;
    row(
        cx,
        ui,
        look,
        "GitLab server",
        "gitlab.com, or the address of your own GitLab server. A token only works on the server it was made for.",
        |ui| {
            ui.horizontal(|ui| {
                use_host = cr::secondary_button(ui, look, tr("Use"), true).clicked();
                text_field(ui, look, typed, "gitlab.com", 170.0);
            });
            false
        },
    );
    if use_host {
        env.action = Some(Action::UseGitlabHost);
    }
}

fn tools(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    let s = &mut *env.s;
    section(cx, "Language servers");
    env.changed |= row(
        cx,
        ui,
        look,
        "Use language servers for diagnostics when one is installed",
        "Errors, completions and go to definition.",
        |ui| switch(ui, &mut s.language_servers),
    );
    section(cx, "Assistant");
    let provider = s.ai_provider.clone();
    let mut open = false;
    row(
        cx,
        ui,
        look,
        "Assistant provider and key",
        "Which model answers, and where. Keys are kept in the system's keyring.",
        |ui| {
            let label = format!("{provider}  ·  {}", tr("Configure…"));
            open = cr::secondary_button(ui, look, &label, true).clicked();
            false
        },
    );
    if open {
        env.action = Some(Action::OpenAssistant);
    }
    env.changed |= row(
        cx,
        ui,
        look,
        "Let the assistant see the open file and the project",
        "Sends the file in the editor, your selection and the folder's file list with each question, so it can answer about your code and propose changes. Off: only what you type is sent.",
        |ui| switch(ui, &mut s.ai_context),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Suggest code as you type",
        "Grey text after the caret that Tab accepts. After each pause in typing it sends the code around the caret to the provider, so it stays off until you turn it on. Ctrl+Alt+Space asks for one suggestion whatever this says.",
        |ui| switch(ui, &mut s.ai_inline),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Suggest the next edit",
        "After a pause, when the change you just made looks needed on another line (a renamed name still used below, a call to update), that line's new text appears at its end and Tab applies it. After each pause it sends the open file to the provider, so it stays off until you turn it on.",
        |ui| switch(ui, &mut s.ai_next_edit),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Let the assistant work on its own",
        "It reads files, edits them and runs commands in the project by itself, and you see every step. Off: it only answers and proposes changes you apply.",
        |ui| switch(ui, &mut s.ai_agent),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Ask before",
        "Everything: before each change and command. Dangerous things: before deleting files, pushing, sudo, or reaching outside the project. Nothing: never asks, although commands that could wipe your files are still refused.",
        |ui| {
            let mut policy = codigo_ai::tools::Policy::from_id(&s.ai_policy);
            let changed = choice(
                ui,
                &mut policy,
                &[
                    (codigo_ai::tools::Policy::Careful, tr("Everything")),
                    (codigo_ai::tools::Policy::Balanced, tr("Dangerous things")),
                    (codigo_ai::tools::Policy::Free, tr("Nothing")),
                ],
            );
            if changed {
                s.ai_policy = policy.id().to_owned();
            }
            changed
        },
    );
    section(cx, "Startup");
    env.changed |= row(
        cx,
        ui,
        look,
        "Open on Home",
        "Your last tabs stay open behind it. Off, Código goes straight back to them.",
        |ui| switch(ui, &mut s.start_on_home),
    );
    env.changed |= row(
        cx,
        ui,
        look,
        "Show the loading banner",
        "Código's banner while the window gets ready.",
        |ui| switch(ui, &mut s.loading_banner),
    );
    if s.loading_banner {
        // The banner's crate carries its own texts in every Nodalia language.
        let texts = nodalia_splash::texts(i18n::current().code());
        env.changed |= row(cx, ui, look, texts.stay, "", |ui| {
            let before = s.banner_stay;
            egui::ComboBox::from_id_salt("banner-stay")
                .selected_text(texts.stay_option(before))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for seconds in nodalia_splash::preference::STAYS {
                        let name = texts.stay_option(seconds);
                        ui.selectable_value(&mut s.banner_stay, seconds, name);
                    }
                });
            s.banner_stay != before
        });
    }
    section(cx, "Updates");
    env.changed |= row(
        cx,
        ui,
        look,
        "Check for updates when Código starts",
        "",
        |ui| switch(ui, &mut s.check_updates),
    );
}

// --- Advanced -------------------------------------------------------------------------------

fn advanced(ui: &mut Ui, env: &mut Env, cx: &mut Cx) {
    let look = env.look;
    section(cx, "Settings file");
    let path = Settings::file().map_or_else(String::new, |p| p.display().to_string());
    block(
        cx,
        ui,
        look,
        "Settings file",
        "settings.json location",
        |ui| {
            ui.label(
                RichText::new(tr(
                    "Everything here is saved in this file. You can also edit it by hand.",
                ))
                .color(color(look.palette.text_secondary)),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(path)
                    .monospace()
                    .size(font_size::BODY - 1.0)
                    .color(color(look.palette.text_tertiary)),
            );
            false
        },
    );
    section(cx, "Reset");
    let armed = env.st.reset_armed;
    let mut clicked = false;
    row(
        cx,
        ui,
        look,
        "Reset all preferences",
        "Goes back to how Código was when it was installed. Your recent projects are kept.",
        |ui| {
            let label = if armed {
                tr("Click again to reset everything")
            } else {
                tr("Reset all preferences")
            };
            clicked = cr::secondary_button(ui, look, label, true).clicked();
            false
        },
    );
    if clicked {
        if armed {
            env.action = Some(Action::ResetAll);
        } else {
            env.st.reset_armed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rulers_come_from_any_list_of_numbers() {
        assert_eq!(parse_rulers("80, 100"), vec![80, 100]);
        assert_eq!(parse_rulers("80 100;120"), vec![80, 100, 120]);
        assert_eq!(parse_rulers(""), Vec::<u16>::new());
        assert_eq!(parse_rulers("abc, -5, 99999999"), vec![5]);
        assert_eq!(rulers_text(&[80, 100]), "80, 100");
    }

    #[test]
    fn every_page_has_a_name() {
        for page in Page::ALL {
            assert!(!page.label().is_empty());
        }
    }

    #[test]
    fn every_colour_slot_has_a_label() {
        let mut seen = std::collections::HashSet::new();
        for slot in Slot::all() {
            assert!(seen.insert(slot_label(slot)), "{slot:?} shares a label");
        }
    }
}
