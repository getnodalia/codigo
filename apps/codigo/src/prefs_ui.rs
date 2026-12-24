// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Preferences window: the suite's shared shell (a list of pages, a search that looks through
//! every setting, and a page of sections) with Código's own pages. What changes how something looks
//! is picked from drawings. Every change is applied and saved as it is made.

use codigo_ai::tools::Policy;
use codigo_engine::settings::{
    Appearance, AutoSave, CursorStyle, IndentStyle, NewLines, Settings, MAX_FONT_SIZE,
    MAX_LINE_HEIGHT, MAX_RECENT, MAX_SCROLLBACK, MAX_UI_SCALE, MAX_WHEEL_SPEED, MIN_FONT_SIZE,
    MIN_LINE_HEIGHT, MIN_RECENT, MIN_SCROLLBACK, MIN_UI_SCALE, MIN_WHEEL_SPEED,
};
use codigo_engine::theme::{self, Colors, Rgb, Slot};
use codigo_syntax::Scope;
use egui::{Align, CornerRadius, FontId, Layout, RichText, Ui};
use nodalia_theme::creator::{self as cr, Look};
use nodalia_theme::engineering::preferences::{self as prefs, pictures, Card, Cx};
use nodalia_theme::font_size;
use nodalia_theme::for_egui::color;
use nodalia_theme::{Accent, Mode};

use crate::app::App;
use crate::fonts::Family;
use crate::i18n::{self, tr, trf, Lang};
use crate::overlays::{heading, modal, Overlay, Shown};
use crate::prefs_art::{self as art, c32, Help, Part};
use crate::syntax_theme;

/// The pages, in order. The two groups are the same in every app of the suite.
fn pages() -> [prefs::Page<'static>; 10] {
    let (interface, development) = (tr("Interface"), tr("Development"));
    [
        prefs::Page::new("appearance", tr("Appearance"), interface)
            .icon("appearance")
            .about(tr("How the window looks and moves.")),
        prefs::Page::new("colors", tr("Colour theme"), interface)
            .icon("palette")
            .about(tr(
                "The colours of the editor. The sample follows every change.",
            )),
        prefs::Page::new("startup", tr("Startup"), interface)
            .icon("home")
            .about(tr("What Código does while it opens.")),
        prefs::Page::new("accounts", tr("Accounts"), interface)
            .icon("key")
            .about(tr("The services Código works with in your name.")),
        prefs::Page::new("advanced", tr("Advanced"), interface)
            .icon("settings")
            .about(tr("Where the settings are kept, and starting over.")),
        prefs::Page::new("editor", tr("Editor"), development)
            .icon("code")
            .about(tr(
                "The font, the cursor and what is drawn around the code.",
            )),
        prefs::Page::new("typing", tr("Typing"), development)
            .icon("keyboard")
            .about(tr("What Código does for you while you write.")),
        prefs::Page::new("files", tr("Files and saving"), development)
            .icon("folder")
            .about(tr("When files are saved and which ones are listed.")),
        prefs::Page::new("terminal", tr("Terminal"), development)
            .icon("terminal")
            .about(tr("The shell it starts and how it is shown.")),
        prefs::Page::new("tools", tr("Tools and assistant"), development)
            .icon("sparkle")
            .about(tr("Language servers, and how far the assistant may go.")),
    ]
}

/// What the window remembers while it is open.
pub struct PrefsState {
    shell: prefs::State,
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
            shell: prefs::State::default(),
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

/// The least height that has room for the whole list of pages.
const LEAST_HEIGHT: f32 = 500.0;
/// Height of the line of text in a field.
const FIELD_LINE: f32 = 20.0;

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
    LetAgentsIn,
    CopyMcpSetup,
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
        let agents = &mut app.door.agents;
        // Fixed, so the window never changes size from page to page. In a window too low for the
        // list of pages, the whole of it scrolls.
        egui::ScrollArea::vertical()
            .id_salt("prefs-window")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let size = egui::vec2(ui.available_width(), height.max(LEAST_HEIGHT));
                let rect = ui.allocate_space(size).1;
                let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(rect));
                let shell = crate::ui::eng_look(look);
                let nothing = trf("No settings match “{}”.", &[st.shell.query.trim()]);
                let labels = prefs::Labels {
                    search: tr("Search settings"),
                    no_match: &nothing,
                };
                let mut state = std::mem::take(&mut st.shell);
                let mut env = Env {
                    look,
                    s: settings,
                    agents,
                    fonts,
                    st: &mut st,
                    accounts: &accounts,
                    changed: false,
                    action: None,
                };
                prefs::show(ui, &shell, &pages(), &mut state, &labels, |ui, cx, id| {
                    env.page(ui, cx, id)
                });
                changed |= env.changed;
                if let Some(a) = env.action {
                    action = Some(a);
                }
                st.shell = state;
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
        Some(Action::LetAgentsIn) => {
            if let Err(e) = app.door.save() {
                app.toast(e.to_string());
            }
        }
        Some(Action::CopyMcpSetup) => {
            if let Some(setup) = crate::door::setup() {
                ctx.copy_text(setup);
                app.toast(tr("Copied."));
            }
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
    /// Agents on this computer may work here; kept with the settings all Nodalia apps share.
    agents: &'a mut bool,
    fonts: Option<&'a [Family]>,
    st: &'a mut PrefsState,
    accounts: &'a Accounts,
    changed: bool,
    action: Option<Action>,
}

fn text_field(ui: &mut Ui, look: &Look, text: &mut String, hint: &str, width: f32) -> bool {
    // A box of its own height: in the middle of a row the frame would take the whole of it.
    let size = egui::vec2(width + 18.0, FIELD_LINE + 10.0);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().interact_size.y = FIELD_LINE;
        nodalia_theme::engineering::field(&crate::ui::eng_look(look))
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
) -> bool {
    ui.add(
        nodalia_theme::slider::Slider::new(value, range)
            .suffix(suffix.to_owned())
            .max_decimals(2),
    )
    .changed()
}

/// Buttons in a row that pick one of several values.
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    cx: &Cx,
    label: &str,
    hint: &str,
    options: &[(T, &str)],
    value: &mut T,
) -> bool {
    let names: Vec<&str> = options.iter().map(|o| o.1).collect();
    // A value none of them stands for, such as one typed into the file, leaves all unselected.
    let at = options.iter().position(|o| o.0 == *value);
    let picked = cx.choice(ui, label, hint, &names, at.unwrap_or(usize::MAX));
    pick(picked, options.iter().map(|o| o.0), value)
}

/// The same with a drawing for each value.
fn cards<T: Copy + PartialEq>(
    ui: &mut Ui,
    cx: &Cx,
    label: &str,
    hint: &str,
    options: &[(T, Card)],
    value: &mut T,
) -> bool {
    let list: Vec<Card> = options.iter().map(|o| o.1).collect();
    let at = options.iter().position(|o| o.0 == *value);
    let picked = cx.cards(ui, label, hint, &list, at.unwrap_or(usize::MAX));
    pick(picked, options.iter().map(|o| o.0), value)
}

fn pick<T>(picked: Option<usize>, mut values: impl Iterator<Item = T>, value: &mut T) -> bool {
    match picked.and_then(|i| values.nth(i)) {
        Some(v) => {
            *value = v;
            true
        }
        None => false,
    }
}

/// Things that are each on or off, as drawings. The section above them names the group.
fn tiles(ui: &mut Ui, cx: &Cx, flags: &mut [(Card, &mut bool)]) -> bool {
    let shown: Vec<(Card, bool)> = flags.iter().map(|(card, on)| (*card, **on)).collect();
    let hint = tr("Click one to turn it on or off");
    let Some((_, flag)) = cx
        .tiles(ui, "", hint, &shown)
        .and_then(|i| flags.get_mut(i))
    else {
        return false;
    };
    **flag = !**flag;
    true
}

fn button(ui: &mut Ui, cx: &Cx, look: &Look, label: &str, hint: &str, text: &str) -> bool {
    cx.row(ui, label, hint, |ui| {
        cr::secondary_button(ui, look, text, true).clicked()
    })
    .unwrap_or(false)
}

impl Env<'_> {
    fn page(&mut self, ui: &mut Ui, cx: &Cx, id: &str) {
        match id {
            "appearance" => self.appearance(ui, cx),
            "colors" => self.colors(ui, cx),
            "startup" => self.startup(ui, cx),
            "accounts" => self.accounts(ui, cx),
            "advanced" => self.advanced(ui, cx),
            "editor" => self.editor(ui, cx),
            "typing" => self.typing(ui, cx),
            "files" => self.files(ui, cx),
            "terminal" => self.terminal(ui, cx),
            _ => self.tools(ui, cx),
        }
    }

    // --- Interface --------------------------------------------------------------------------

    fn appearance(&mut self, ui: &mut Ui, cx: &Cx) {
        let (s, st) = (&mut *self.s, &mut *self.st);
        let mut changed = false;
        cx.section(ui, tr("Theme"), |ui| {
            let system = pictures::theme_system(Accent::Codigo);
            let light = pictures::theme(Mode::Light, Accent::Codigo);
            let dark = pictures::theme(Mode::Dark, Accent::Codigo);
            changed |= cards(
                ui,
                cx,
                tr("Window theme"),
                tr("Follow the system, or always light or dark."),
                &[
                    (Appearance::System, Card::new(tr("System"), &system)),
                    (Appearance::Light, Card::new(tr("Light"), &light)),
                    (Appearance::Dark, Card::new(tr("Dark"), &dark)),
                ],
                &mut s.appearance,
            );
            let (normal, high) = (pictures::contrast(false), pictures::contrast(true));
            changed |= cards(
                ui,
                cx,
                tr("Contrast"),
                tr("Stronger borders and text, for easier reading."),
                &[
                    (false, Card::new(tr("Standard"), &normal)),
                    (true, Card::new(tr("High contrast"), &high)),
                ],
                &mut s.high_contrast,
            );
        });
        if nodalia_app_icon::installed(ui.ctx()) {
            let code = crate::i18n::current().code();
            let title = nodalia_app_icon::texts(code).title;
            cx.block(ui, title, |ui| {
                let ink = nodalia_theme::for_egui::color(cx.look().palette.text_primary);
                let font = nodalia_theme::engineering::panel_title();
                ui.add_space(18.0);
                ui.label(egui::RichText::new(title).font(font).color(ink));
                ui.add_space(6.0);
                nodalia_app_icon::preferences(ui, code);
            });
        }
        cx.section(ui, tr("Window"), |ui| {
            changed |= zoom(ui, cx, s, &mut st.zoom);
            let (moves, still) = (pictures::motion(true), pictures::motion(false));
            changed |= cards(
                ui,
                cx,
                tr("Reduce motion"),
                tr("Turns the animations off."),
                &[
                    (false, Card::new(tr("Animated"), &moves)),
                    (true, Card::new(tr("Still"), &still)),
                ],
                &mut s.reduced_motion,
            );
            if crate::chrome::NDL_CONTROLS_POSSIBLE {
                let (ndl, native) = (
                    pictures::window_buttons(true),
                    pictures::window_buttons(false),
                );
                changed |= cards(
                    ui,
                    cx,
                    tr("Window buttons"),
                    tr("A change takes effect when Código restarts."),
                    &[
                        (false, Card::new("Nodalia", &ndl)),
                        (true, Card::new(tr("System"), &native)),
                    ],
                    &mut s.native_window_controls,
                );
            }
        });
        cx.section(ui, tr("Language"), |ui| changed |= language(ui, cx, s));
        self.changed |= changed;
    }

    fn colors(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        sample(ui, cx, self.s, look);
        cx.section(ui, tr("Theme"), |ui| {
            self.changed |= theme_cards(ui, cx, look, self.s);
            let import = button(
                ui,
                cx,
                look,
                tr("Import a VS Code theme…"),
                tr("Reads a theme file (.json) and uses its colours for the editor."),
                tr("Choose a file…"),
            );
            if import {
                self.action = Some(Action::ImportTheme);
            }
            let any = !self.s.color_overrides.is_empty();
            let reset = cx.row(
                ui,
                tr("Reset colours"),
                tr("Goes back to the colours of the theme."),
                |ui| cr::secondary_button(ui, look, tr("Reset"), any).clicked(),
            );
            if reset == Some(true) {
                self.s.color_overrides.clear();
                self.changed = true;
            }
        });
        for (title, code) in [(tr("Editor colours"), false), (tr("Code colours"), true)] {
            cx.section(ui, title, |ui| {
                for slot in Slot::all().filter(|s| matches!(s, Slot::Syntax(_)) == code) {
                    self.changed |= slot_row(ui, cx, look, self.s, slot);
                }
            });
        }
    }

    fn startup(&mut self, ui: &mut Ui, cx: &Cx) {
        let s = &mut *self.s;
        let mut changed = false;
        let (home, tabs) = (art::start(true), art::start(false));
        changed |= cards(
            ui,
            cx,
            tr("When Código opens"),
            tr("On Home, your last tabs stay open behind it."),
            &[
                (true, Card::new(tr("Home"), &home)),
                (false, Card::new(tr("Your last tabs"), &tabs)),
            ],
            &mut s.start_on_home,
        );
        changed |= cx.switch(
            ui,
            tr("Show the loading banner"),
            tr("Código's banner while the window gets ready."),
            &mut s.loading_banner,
        );
        if s.loading_banner {
            // The banner's crate carries its own texts in every Nodalia language.
            let texts = nodalia_splash::texts(i18n::current().code());
            let stay = cx.row(ui, texts.stay, "", |ui| {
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
            changed |= stay.unwrap_or(false);
        }
        changed |= cx.switch(
            ui,
            tr("Check for updates when Código starts"),
            "",
            &mut s.check_updates,
        );
        self.changed |= changed;
    }

    fn accounts(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        let accounts = self.accounts;
        cx.section(ui, "GitHub", |ui| {
            let label = match &accounts.github {
                Some(user) => trf("Signed in as {}", &[user]),
                None => tr("Sign in…").to_owned(),
            };
            let open = button(
                ui,
                cx,
                look,
                tr("GitHub account"),
                tr("Pull requests, issues and cloning. The token is kept in the system's keyring."),
                &label,
            );
            if open {
                self.action = Some(Action::ShowGitHub);
            }
        });
        cx.section(ui, "GitLab", |ui| {
            let label = match &accounts.gitlab {
                Some(user) => trf("Signed in as {} on {}", &[user, &accounts.gitlab_host]),
                None => tr("Sign in…").to_owned(),
            };
            let open = button(
                ui,
                cx,
                look,
                tr("GitLab account"),
                tr("Merge requests, issues and cloning. The token is kept in the system's keyring."),
                &label,
            );
            if open {
                self.action = Some(Action::ShowGitLab);
            }
            let typed = &mut self.st.gitlab_host;
            let used = cx.row(
                ui,
                tr("GitLab server"),
                tr("gitlab.com, or the address of your own GitLab server. A token only works on the server it was made for."),
                |ui| {
                    let used = cr::secondary_button(ui, look, tr("Use"), true).clicked();
                    text_field(ui, look, typed, "gitlab.com", 170.0);
                    used
                },
            );
            if used == Some(true) {
                self.action = Some(Action::UseGitlabHost);
            }
        });
    }

    fn advanced(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        cx.section(ui, tr("Settings file"), |ui| {
            let path = Settings::file().map_or_else(String::new, |p| p.display().to_string());
            let _ = cx.row(
                ui,
                tr("Settings file"),
                tr("Everything here is saved in this file. You can also edit it by hand."),
                |ui| {
                    let text = RichText::new(path)
                        .monospace()
                        .size(font_size::BODY - 1.0)
                        .color(color(look.palette.text_secondary));
                    ui.set_max_width(360.0);
                    ui.add(egui::Label::new(text).truncate().selectable(true));
                },
            );
        });
        cx.section(ui, tr("Reset"), |ui| {
            let armed = self.st.reset_armed;
            let label = if armed {
                tr("Click again to reset everything")
            } else {
                tr("Reset")
            };
            let clicked = button(
                ui,
                cx,
                look,
                tr("Reset all preferences"),
                tr("Goes back to how Código was when it was installed. Your recent projects are kept."),
                label,
            );
            if clicked && armed {
                self.action = Some(Action::ResetAll);
            }
            self.st.reset_armed |= clicked;
        });
    }

    // --- Development ------------------------------------------------------------------------

    fn editor(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        sample(ui, cx, self.s, look);
        cx.section(ui, tr("Font"), |ui| {
            self.font(ui, cx);
            let s = &mut *self.s;
            let size = cx.row(
                ui,
                tr("Font size"),
                tr("The size of the code, in points."),
                |ui| slider(ui, &mut s.font_size, MIN_FONT_SIZE..=MAX_FONT_SIZE, " pt"),
            );
            let height = cx.row(
                ui,
                tr("Line height"),
                tr("How much room each line takes, as a multiple of the font size."),
                |ui| {
                    let range = MIN_LINE_HEIGHT..=MAX_LINE_HEIGHT;
                    slider(ui, &mut s.line_height, range, "×")
                },
            );
            self.changed |= size == Some(true) || height == Some(true);
        });
        let s = &mut *self.s;
        let st = &mut *self.st;
        let mut changed = false;
        cx.section(ui, tr("Cursor"), |ui| {
            let (line, block, under) = (
                art::cursor(CursorStyle::Line),
                art::cursor(CursorStyle::Block),
                art::cursor(CursorStyle::Underline),
            );
            changed |= cards(
                ui,
                cx,
                tr("Cursor style"),
                "",
                &[
                    (CursorStyle::Line, Card::new(tr("Line"), &line)),
                    (CursorStyle::Block, Card::new(tr("Block"), &block)),
                    (CursorStyle::Underline, Card::new(tr("Underline"), &under)),
                ],
                &mut s.cursor_style,
            );
            changed |= cx.switch(ui, tr("Blinking cursor"), "", &mut s.cursor_blink);
        });
        cx.section(ui, tr("Display"), |ui| {
            let numbers = art::part(Part::LineNumbers);
            let folding = art::part(Part::Folding);
            let minimap = art::part(Part::Minimap);
            let sticky = art::part(Part::Sticky);
            let blame = art::part(Part::Blame);
            let active = art::part(Part::ActiveLine);
            let brackets = art::part(Part::Brackets);
            let same = art::part(Part::Occurrences);
            let guides = art::part(Part::IndentGuides);
            let spaces = art::part(Part::Whitespace);
            let wrap = art::part(Part::Wrap);
            let mut parts = [
                (Card::new(tr("Line numbers"), &numbers), &mut s.line_numbers),
                (
                    Card::new(tr("Highlight the current line"), &active),
                    &mut s.highlight_active_line,
                ),
                (
                    Card::new(tr("Show the minimap"), &minimap)
                        .note(tr("An overview of the whole file beside the editor.")),
                    &mut s.minimap,
                ),
                (
                    Card::new(tr("Show who changed the line"), &blame).note(tr(
                        "Who last changed the line the cursor is on, at the end of the line.",
                    )),
                    &mut s.blame,
                ),
                (
                    Card::new(tr("Code folding"), &folding)
                        .note(tr("Chevrons in the gutter to collapse blocks of code.")),
                    &mut s.code_folding,
                ),
                (
                    Card::new(tr("Sticky scroll"), &sticky).note(tr(
                        "Keep the lines that open the blocks you are inside pinned to the top.",
                    )),
                    &mut s.sticky_scroll,
                ),
                (
                    Card::new(tr("Match brackets"), &brackets).note(tr(
                        "Mark the bracket beside the cursor and the one it pairs with.",
                    )),
                    &mut s.bracket_matching,
                ),
                (
                    Card::new(tr("Highlight occurrences"), &same).note(tr(
                        "Shade the other places the word under the cursor appears.",
                    )),
                    &mut s.highlight_occurrences,
                ),
                (
                    Card::new(tr("Indent guides"), &guides)
                        .note(tr("Thin vertical lines at each level of indentation.")),
                    &mut s.indent_guides,
                ),
                (
                    Card::new(tr("Show whitespace"), &spaces)
                        .note(tr("Spaces and tabs as dots and arrows.")),
                    &mut s.show_whitespace,
                ),
                (
                    Card::new(tr("Word wrap"), &wrap).note(tr(
                        "Long lines continue on the next row instead of scrolling sideways.",
                    )),
                    &mut s.word_wrap,
                ),
            ];
            changed |= tiles(ui, cx, &mut parts);
            let ruled = cx.row(
                ui,
                tr("Rulers"),
                tr("Columns where a thin line is drawn, such as 80, 100."),
                |ui| text_field(ui, look, &mut st.rulers, "80, 100", 140.0),
            );
            if ruled == Some(true) {
                s.rulers = parse_rulers(&st.rulers);
                changed = true;
            }
        });
        cx.section(ui, tr("Scrolling"), |ui| {
            changed |= cx.switch(
                ui,
                tr("Scroll past the end of the file"),
                "",
                &mut s.scroll_past_end,
            );
            let wheel = cx.row(ui, tr("Wheel speed"), "", |ui| {
                slider(
                    ui,
                    &mut s.wheel_speed,
                    MIN_WHEEL_SPEED..=MAX_WHEEL_SPEED,
                    "×",
                )
            });
            changed |= wheel == Some(true);
        });
        self.changed |= changed;
    }

    /// The code font: the one in use, and a list of the installed ones to pick from.
    fn font(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        let current = if self.s.font_family.is_empty() {
            tr("Built-in")
        } else {
            self.s.font_family.as_str()
        };
        let label = format!("{current}  ▾");
        let clicked = cx.row(
            ui,
            tr("Code font"),
            tr("Any font installed on this computer. Fixed-width ones are the best for code."),
            |ui| cr::secondary_button(ui, look, &label, true).clicked(),
        );
        let st = &mut *self.st;
        st.font_open ^= clicked == Some(true);
        if !st.font_open || clicked.is_none() {
            return;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            cr::search_field(ui, look, &mut st.font_query, tr("Search fonts"), 240.0);
            ui.checkbox(&mut st.mono_only, tr("Fixed-width only"));
            if !self.s.font_family.is_empty()
                && cr::secondary_button(ui, look, tr("Use the built-in font"), true).clicked()
            {
                self.s.font_family.clear();
                self.changed = true;
            }
        });
        ui.add_space(4.0);
        let Some(fonts) = self.fonts else {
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
            ui.label(
                RichText::new(tr("No font matches.")).color(color(look.palette.text_secondary)),
            );
            return;
        }
        cr::field_frame(look).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("prefs-fonts")
                .max_height(220.0)
                .show_rows(ui, 26.0, shown.len(), |ui, range| {
                    for family in shown.get(range).into_iter().flatten() {
                        let selected = self.s.font_family == family.name;
                        let resp = ui.selectable_label(selected, family.name.as_str());
                        if resp.clicked() {
                            self.s.font_family = family.name.clone();
                            self.changed = true;
                        }
                    }
                });
        });
    }

    fn typing(&mut self, ui: &mut Ui, cx: &Cx) {
        let s = &mut *self.s;
        let mut changed = false;
        let pairs = art::typing(Help::Pairs);
        let suggest = art::typing(Help::Suggest);
        let enter = art::typing(Help::Enter);
        changed |= tiles(
            ui,
            cx,
            &mut [
                (
                    Card::new(tr("Close brackets and quotes automatically"), &pairs),
                    &mut s.auto_close_pairs,
                ),
                (
                    Card::new(tr("Suggest while typing"), &suggest),
                    &mut s.suggest_while_typing,
                ),
                (
                    Card::new(tr("Accept suggestions with Enter"), &enter),
                    &mut s.suggest_enter,
                ),
            ],
        );
        if s.suggest_while_typing {
            changed |= choice(
                ui,
                cx,
                tr("Letters before suggesting"),
                "",
                &[(1, "1"), (2, "2"), (3, "3"), (4, "4"), (5, "5")],
                &mut s.suggest_after,
            );
        }
        cx.section(ui, tr("Indentation"), |ui| {
            let (language, spaces, tabs) = (
                art::indent(IndentStyle::Language),
                art::indent(IndentStyle::Spaces),
                art::indent(IndentStyle::Tabs),
            );
            changed |= cards(
                ui,
                cx,
                tr("Indentation of new files"),
                "",
                &[
                    (
                        IndentStyle::Language,
                        Card::new(tr("By language"), &language),
                    ),
                    (IndentStyle::Spaces, Card::new(tr("Spaces"), &spaces)),
                    (IndentStyle::Tabs, Card::new(tr("Tabs"), &tabs)),
                ],
                &mut s.indent_style,
            );
            if s.indent_style == IndentStyle::Spaces {
                changed |= choice(
                    ui,
                    cx,
                    tr("Spaces per level"),
                    "",
                    &[(2, "2"), (3, "3"), (4, "4"), (8, "8")],
                    &mut s.indent_size,
                );
            }
            changed |= choice(
                ui,
                cx,
                tr("Width of a tab"),
                "",
                &[
                    (0, tr("By language")),
                    (2, "2"),
                    (3, "3"),
                    (4, "4"),
                    (8, "8"),
                ],
                &mut s.tab_width,
            );
        });
        self.changed |= changed;
    }

    fn files(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        let s = &mut *self.s;
        let mut changed = false;
        cx.section(ui, tr("Saving"), |ui| {
            let (off, focus, delay) = (
                art::auto_save(AutoSave::Off),
                art::auto_save(AutoSave::OnFocusLoss),
                art::auto_save(AutoSave::AfterDelay),
            );
            changed |= cards(
                ui,
                cx,
                tr("Auto save"),
                tr("Saves changed files by itself."),
                &[
                    (AutoSave::Off, Card::new(tr("Off"), &off)),
                    (
                        AutoSave::OnFocusLoss,
                        Card::new(tr("When the window loses focus"), &focus),
                    ),
                    (AutoSave::AfterDelay, Card::new(tr("After a delay"), &delay)),
                ],
                &mut s.auto_save,
            );
            if s.auto_save == AutoSave::AfterDelay {
                let mut seconds = s.auto_save_delay_ms as f32 / 1000.0;
                let moved = cx.row(
                    ui,
                    tr("Auto save delay"),
                    tr("How long after the last edit."),
                    |ui| slider(ui, &mut seconds, 0.2..=60.0, " s"),
                );
                if moved == Some(true) {
                    s.auto_save_delay_ms = (seconds * 1000.0).round() as u64;
                    changed = true;
                }
            }
            let (trim, newline) = (art::part(Part::Trim), art::part(Part::FinalNewline));
            changed |= tiles(
                ui,
                cx,
                &mut [
                    (
                        Card::new(tr("Trim trailing whitespace on save"), &trim),
                        &mut s.trim_trailing_whitespace_on_save,
                    ),
                    (
                        Card::new(tr("Insert a final newline on save"), &newline),
                        &mut s.insert_final_newline_on_save,
                    ),
                ],
            );
            let (lf, crlf) = (art::new_lines(NewLines::Lf), art::new_lines(NewLines::Crlf));
            changed |= cards(
                ui,
                cx,
                tr("Line endings of new files"),
                "",
                &[
                    (NewLines::Lf, Card::new("LF", &lf).note("Linux, macOS")),
                    (NewLines::Crlf, Card::new("CRLF", &crlf).note("Windows")),
                ],
                &mut s.new_lines,
            );
        });
        cx.section(ui, tr("Explorer"), |ui| {
            let (hidden, ignored) = (art::tree(false), art::tree(true));
            changed |= tiles(
                ui,
                cx,
                &mut [
                    (
                        Card::new(tr("Show hidden files"), &hidden),
                        &mut s.show_hidden_files,
                    ),
                    (
                        Card::new(tr("Show the files Git ignores"), &ignored),
                        &mut s.show_ignored_files,
                    ),
                ],
            );
        });
        cx.section(ui, tr("Recent folders"), |ui| {
            let kept = cx.row(ui, tr("Recent folders to remember"), "", |ui| {
                let range = MIN_RECENT..=MAX_RECENT;
                ui.add(nodalia_theme::slider::Slider::new(
                    &mut s.recent_limit,
                    range,
                ))
            });
            if let Some(slider) = kept {
                // Only once it is let go: dragging past a small number must not forget folders.
                if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                    s.recent_projects.truncate(s.recent_limit);
                }
                changed |= slider.changed() || slider.drag_stopped();
            }
            let any = !s.recent_projects.is_empty();
            let forget = cx.row(ui, tr("Forget the recent folders"), "", |ui| {
                cr::secondary_button(ui, look, tr("Forget"), any).clicked()
            });
            if forget == Some(true) {
                s.recent_projects.clear();
                changed = true;
            }
        });
        self.changed |= changed;
    }

    fn terminal(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        let s = &mut *self.s;
        let mut changed = false;
        cx.section(ui, tr("Shell"), |ui| {
            let typed = cx.row(
                ui,
                tr("Shell program"),
                tr("A path or a name such as fish or zsh. Empty uses your login shell."),
                |ui| text_field(ui, look, &mut s.terminal_shell, tr("Login shell"), 220.0),
            );
            changed |= typed == Some(true);
        });
        cx.section(ui, tr("Display"), |ui| {
            let mut own_size = s.terminal_font_size > 0.0;
            if cx.switch(ui, tr("Own text size for the terminal"), "", &mut own_size) {
                s.terminal_font_size = if own_size { s.font_size } else { 0.0 };
                changed = true;
            }
            if own_size {
                let size = cx.row(ui, tr("Font size"), "", |ui| {
                    let range = MIN_FONT_SIZE..=MAX_FONT_SIZE;
                    slider(ui, &mut s.terminal_font_size, range, " pt")
                });
                changed |= size == Some(true);
            }
            let lines = cx.row(
                ui,
                tr("Lines the terminal remembers"),
                tr("For the terminals opened from now on."),
                |ui| {
                    let range = MIN_SCROLLBACK..=MAX_SCROLLBACK;
                    let slider =
                        nodalia_theme::slider::Slider::new(&mut s.terminal_scrollback, range);
                    ui.add(slider.logarithmic(true)).changed()
                },
            );
            changed |= lines == Some(true);
        });
        self.changed |= changed;
    }

    fn tools(&mut self, ui: &mut Ui, cx: &Cx) {
        let look = self.look;
        let s = &mut *self.s;
        let mut changed = false;
        let mut open = false;
        let mut action = None;
        cx.section(ui, tr("Language servers"), |ui| {
            changed |= cx.switch(
                ui,
                tr("Use language servers for diagnostics when one is installed"),
                tr("Errors, completions and go to definition."),
                &mut s.language_servers,
            );
        });
        cx.section(ui, tr("Assistant"), |ui| {
            let provider = crate::ai_ui::provider_name(codigo_ai::Provider::from_id(&s.ai_provider));
            let label = format!("{provider}  ·  {}", tr("Configure…"));
            open = button(
                ui,
                cx,
                look,
                tr("Assistant provider and key"),
                tr("Which model answers, and where. Keys are kept in the system's keyring."),
                &label,
            );
            changed |= cx.switch(
                ui,
                tr("Let the assistant see the open file and the project"),
                tr("Sends the file in the editor, your selection and the folder's file list with each question, so it can answer about your code and propose changes. Off: only what you type is sent."),
                &mut s.ai_context,
            );
            changed |= cx.switch(
                ui,
                tr("Suggest code as you type"),
                tr("Grey text after the caret that Tab accepts. After each pause in typing it sends the code around the caret to the provider, so it stays off until you turn it on. Ctrl+Alt+Space asks for one suggestion whatever this says."),
                &mut s.ai_inline,
            );
            changed |= cx.switch(
                ui,
                tr("Suggest the next edit"),
                tr("After a pause, when the change you just made looks needed on another line (a renamed name still used below, a call to update), that line's new text appears at its end and Tab applies it. After each pause it sends the open file to the provider, so it stays off until you turn it on."),
                &mut s.ai_next_edit,
            );
            changed |= cx.switch(
                ui,
                tr("Let the assistant work on its own"),
                tr("It reads files, edits them and runs commands in the project by itself, and you see every step. Off: it only answers and proposes changes you apply."),
                &mut s.ai_agent,
            );
            let mut policy = Policy::from_id(&s.ai_policy);
            let picked = choice(
                ui,
                cx,
                tr("Ask before"),
                tr("Everything: before each change and command. Dangerous things: before deleting files, pushing, sudo, or reaching outside the project. Nothing: never asks, although commands that could wipe your files are still refused."),
                &[
                    (Policy::Careful, tr("Everything")),
                    (Policy::Balanced, tr("Dangerous things")),
                    (Policy::Free, tr("Nothing")),
                ],
                &mut policy,
            );
            if picked {
                s.ai_policy = policy.id().to_owned();
                changed = true;
            }
            let door = cx.switch(
                ui,
                tr("Let agents on this computer work in Nodalia apps"),
                tr("Claude or another agent works in this window with the assistant's tools: only in this project, asking what the assistant asks, and you see every step."),
                self.agents,
            );
            if door {
                action = Some(Action::LetAgentsIn);
            }
            if *self.agents
                && button(
                    ui,
                    cx,
                    look,
                    tr("Connect an agent"),
                    tr("Paste it into the MCP settings of Claude or another agent."),
                    tr("Copy MCP setup"),
                )
            {
                action = Some(Action::CopyMcpSetup);
            }
        });
        self.changed |= changed;
        if action.is_some() {
            self.action = action;
        }
        if open {
            self.action = Some(Action::OpenAssistant);
        }
    }
}

/// The interface zoom: applied when the slider is let go, or it would move under the pointer.
fn zoom(ui: &mut Ui, cx: &Cx, s: &mut Settings, value: &mut f32) -> bool {
    let slider = cx.row(
        ui,
        tr("Interface zoom"),
        tr("Makes the whole window bigger or smaller."),
        |ui| {
            ui.add(
                nodalia_theme::slider::Slider::new(value, MIN_UI_SCALE..=MAX_UI_SCALE)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|t| {
                        let number = t.trim().trim_end_matches('%').parse::<f64>().ok();
                        number.map(|v| v / 100.0)
                    }),
            )
        },
    );
    let applied = slider.is_some_and(|r| r.drag_stopped() || (r.changed() && !r.dragged()));
    if applied {
        s.ui_scale = *value;
    }
    applied
}

fn language(ui: &mut Ui, cx: &Cx, s: &mut Settings) -> bool {
    // `auto` follows the system; a code a later version no longer has does too.
    let before = Lang::from_code(&s.language).map_or("auto", Lang::code);
    let mut code = before;
    let _ = cx.row(
        ui,
        tr("Language"),
        tr("The language of the interface."),
        |ui| {
            let selected = Lang::from_code(code).map_or(tr("System"), |l| l.info().name);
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
        },
    );
    if code == before {
        return false;
    }
    i18n::set(Lang::from_setting(code));
    s.language = code.to_owned();
    true
}

/// The themes, each in its own colours. Picking a dark or light one also moves the window to match.
fn theme_cards(ui: &mut Ui, cx: &Cx, look: &Look, s: &mut Settings) -> bool {
    let nodalia = syntax_theme::nodalia_colors(&look.palette);
    let mut entries: Vec<(&str, &str, Colors, Option<bool>)> =
        vec![(theme::NODALIA, "Nodalia", nodalia, None)];
    for preset in theme::PRESETS {
        entries.push((preset.id, preset.name, preset.colors(), Some(preset.dark)));
    }
    let drawn: Vec<_> = entries.iter().map(|e| art::theme(e.2.clone())).collect();
    let list: Vec<Card> = entries
        .iter()
        .zip(&drawn)
        .map(|(entry, picture)| Card::new(entry.1, picture))
        .collect();
    let selected = entries.iter().position(|e| e.0 == s.color_theme);
    let picked = cx.cards(
        ui,
        tr("Colour theme"),
        tr("Nodalia follows the window. The others also set it light or dark."),
        &list,
        selected.unwrap_or(usize::MAX),
    );
    let Some((id, _, _, dark)) = picked.and_then(|i| entries.get(i)) else {
        return false;
    };
    s.color_theme = (*id).to_owned();
    // The overrides were made for the old theme; they would only recolour the new one.
    s.color_overrides.clear();
    match dark {
        Some(true) => s.appearance = Appearance::Dark,
        Some(false) => s.appearance = Appearance::Light,
        None => {}
    }
    true
}

/// One colour of the editor, with a swatch to change it and a button to take the change back.
fn slot_row(ui: &mut Ui, cx: &Cx, look: &Look, s: &mut Settings, slot: Slot) -> bool {
    let current = syntax_theme::editor_colors(s, &look.palette).get(slot);
    let key = slot.key();
    let overridden = s.color_overrides.contains_key(&key);
    cx.row(ui, slot_label(slot), "", |ui| {
        let mut changed = false;
        let mut rgb = [current.0, current.1, current.2];
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            let picked = Rgb(rgb[0], rgb[1], rgb[2]).hex();
            s.color_overrides.insert(key.clone(), picked);
            changed = true;
        }
        ui.label(
            RichText::new(current.hex())
                .monospace()
                .size(font_size::BODY - 1.0)
                .color(color(look.palette.text_tertiary)),
        );
        if overridden && cr::secondary_button(ui, look, tr("Reset"), true).clicked() {
            s.color_overrides.remove(&key);
            changed = true;
        }
        changed
    })
    .unwrap_or(false)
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

/// A few lines of code drawn the way the editor draws them.
fn sample(ui: &mut Ui, cx: &Cx, s: &Settings, look: &Look) {
    let colors = &syntax_theme::editor_colors(s, &look.palette);
    let (size, line_height, style) = (s.font_size, s.line_height, s.cursor_style);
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
    cx.preview(ui, height + 12.0, |painter, rect| {
        painter.rect_filled(
            rect,
            CornerRadius::same(6),
            c32(colors.get(Slot::Background)),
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
                    CursorStyle::Block => egui::Rect::from_min_size(
                        egui::pos2(end, y + 2.0),
                        egui::vec2(cw, row_h - 4.0),
                    ),
                    CursorStyle::Underline => egui::Rect::from_min_size(
                        egui::pos2(end, y + row_h - 4.0),
                        egui::vec2(cw, 2.0),
                    ),
                };
                painter.rect_filled(r, CornerRadius::ZERO, cursor);
            }
        }
    });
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
    fn every_page_is_found_with_an_icon_and_a_sentence() {
        let mut seen = std::collections::HashSet::new();
        for page in pages() {
            assert!(seen.insert(page.id), "{} is twice", page.id);
            assert!(
                !page.label.is_empty() && !page.about.is_empty(),
                "{}",
                page.id
            );
            assert!(
                nodalia_theme::icons::get(page.icon).is_some(),
                "{}",
                page.icon
            );
        }
    }

    /// Draw the window with `query` in the search, and say how many settings are on each page.
    fn drawn(page: &str, query: &str, s: &mut Settings) -> usize {
        let ctx = egui::Context::default();
        nodalia_theme::engineering::install_fonts(&ctx);
        let look = Look::new(Mode::Dark.palette_with(Accent::Codigo));
        let mut st = PrefsState {
            shell: prefs::State::default(),
            zoom: 1.0,
            font_open: true,
            font_query: String::new(),
            mono_only: true,
            rulers: String::new(),
            gitlab_host: String::new(),
            reset_armed: false,
            dirty: false,
        };
        let accounts = Accounts {
            github: None,
            gitlab: Some("ada".to_owned()),
            gitlab_host: "gitlab.com".to_owned(),
        };
        let mut state = prefs::State {
            page: page.to_owned(),
            query: query.to_owned(),
        };
        let mut count = 0;
        let mut agents = true;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut env = Env {
                look: &look,
                s,
                agents: &mut agents,
                fonts: Some(&[]),
                st: &mut st,
                accounts: &accounts,
                changed: false,
                action: None,
            };
            let shell = crate::ui::eng_look(&look);
            let labels = prefs::Labels::default();
            prefs::show(ui, &shell, &pages(), &mut state, &labels, |ui, cx, id| {
                env.page(ui, cx, id);
                count = cx.drawn();
            });
            assert!(!env.changed, "{page}: only looking changed a setting");
            assert!(env.action.is_none());
        });
        out.textures_delta.clear();
        count
    }

    #[test]
    fn every_page_draws_without_changing_a_setting() {
        let mut s = Settings {
            auto_save: AutoSave::AfterDelay,
            indent_style: IndentStyle::Spaces,
            // Values no card or segment stands for, as a hand-edited file may have.
            color_theme: "gone".to_owned(),
            indent_size: 7,
            terminal_font_size: 12.0,
            ..Settings::default()
        };
        let before = s.clone();
        for page in pages() {
            assert!(drawn(page.id, "", &mut s) > 0, "{} is empty", page.id);
        }
        assert_eq!(s, before);
    }

    #[test]
    fn the_search_looks_through_every_page() {
        let mut s = Settings::default();
        assert_eq!(drawn("", "Dracula", &mut s), 1);
        assert_eq!(drawn("", "GITLAB.COM", &mut s), 1);
        assert_eq!(drawn("", "zzzz", &mut s), 0);
    }

    #[test]
    fn every_colour_slot_has_a_label() {
        let mut seen = std::collections::HashSet::new();
        for slot in Slot::all() {
            assert!(seen.insert(slot_label(slot)), "{slot:?} shares a label");
        }
    }
}
