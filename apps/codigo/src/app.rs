// SPDX-License-Identifier: MIT OR Apache-2.0
//! The application: its state, the commands, background work and the frame loop.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use codigo_engine::{
    Appearance, AutoSave, Cmd, DocId, Document, Hub, OpenError, SaveError, SessionState, Settings,
};
use codigo_text::{Query, Selection};
use codigo_workspace::{self as ws, GitInfo, SearchOptions, SearchResult};
use egui::{Event, Key, Modifiers};
use nodalia_theme::creator::Look;
use nodalia_theme::for_egui::Appearance as NdlAppearance;
use nodalia_theme::{Accent, Mode};

use crate::editor::{self, Output};
use crate::explorer::Explorer;
use crate::i18n::{self, tr, trf, Lang};
use crate::overlays::Overlay;
use crate::{chrome, ui, updates};

pub const NAME: &str = "Código";

/// Work that finished off the window thread.
pub enum Msg {
    Files(PathBuf, Vec<String>),
    Search(u64, Result<SearchResult, String>),
    /// A replace over the project finished.
    Replaced(Result<ws::ReplaceSummary, String>),
    Git(PathBuf, Option<GitInfo>),
    /// A file's changed lines against git, for the gutter.
    Marks(PathBuf, Vec<ws::LineChange>),
    /// Who last changed each line of a file, read for this revision of its text.
    Blame(PathBuf, u64, Vec<codigo_git::BlameLine>),
    Quality(u64, codigo_quality::Report),
    /// A file operation from the tree's context menu finished.
    FileOp(crate::file_ui::Done),
    /// The program to debug was built and a debugger found, or why not.
    DebugSpec(
        u64,
        Result<codigo_dap::LaunchSpec, crate::debug_ui::Failure>,
    ),
    /// Nothing to debug was recognised: ask the person what to start.
    DebugAsk(u64, String),
    /// A big file was read off the window thread.
    Opened(Opening, Box<Result<Document, OpenError>>),
    /// Git ran on a worker thread.
    Vcs(crate::vcs_ui::GitMsg),
    /// GitHub answered on a worker thread.
    Gh(crate::github_ui::GhMsg),
    /// GitLab answered on a worker thread.
    Gl(crate::gitlab_ui::GlMsg),
    /// The assistant answered on a worker thread.
    Ai(crate::ai_ui::AiMsg),
    /// A file chooser was closed, or could not open.
    Pick(crate::dialogs::Reply),
    /// The fonts installed on this computer were listed.
    Fonts(Vec<crate::fonts::Family>),
}

/// Files above this size are read on a worker thread; smaller ones open before the next frame.
const OPEN_IN_BACKGROUND_BYTES: u64 = 192 * 1024;

/// `SF_DATALESS` from macOS's `<sys/stat.h>`: the file's contents are not on this disk (iCloud
/// Drive, another File Provider) and reading it first downloads them.
const SF_DATALESS: u32 = 0x4000_0000;

/// Whether a file has to be read off the window thread: it is big, or reading it starts a
/// download that can take minutes (or never end offline).
fn read_in_background(len: u64, flags: u32) -> bool {
    len > OPEN_IN_BACKGROUND_BYTES || flags & SF_DATALESS != 0
}

/// The BSD file flags, which only macOS has; `0` elsewhere.
fn file_flags(meta: &std::fs::Metadata) -> u32 {
    #[cfg(target_os = "macos")]
    {
        std::os::macos::fs::MetadataExt::st_flags(meta)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = meta;
        0
    }
}

/// A file being read in the background, and what to do when it is there.
#[derive(Clone)]
pub struct Opening {
    pub id: DocId,
    pub path: PathBuf,
    pub line: Option<usize>,
    pub focus: bool,
}

pub struct Tab {
    pub doc: Document,
    pub view: editor::View,
}

/// Two views of the open files side by side. Each side shows one file; the side that has the
/// keyboard follows the active tab, so choosing a tab fills the pane you are in.
pub struct Split {
    pub left: DocId,
    pub right: DocId,
    pub right_focused: bool,
    /// The right side's own view when both sides show the same file.
    pub twin: editor::View,
}

pub struct Toast {
    pub text: String,
    pub until: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    Explorer,
    Search,
    Quality,
    Problems,
    Debug,
    Git,
    GitHub,
    GitLab,
}

/// The find bar's state.
pub struct Find {
    pub open: bool,
    pub replace: bool,
    pub query: Query,
    pub with: String,
    /// Take keyboard focus into the field on the next frame.
    pub focus: bool,
    pub matcher: Option<codigo_text::search::Matcher>,
    pub error: Option<String>,
    pub count: usize,
    pub current: Option<usize>,
    /// Revision and query the counts were made for.
    pub stamp: (DocId, u64, Query),
}

impl Default for Find {
    fn default() -> Self {
        Find {
            open: false,
            replace: false,
            query: Query::default(),
            with: String::new(),
            focus: false,
            matcher: None,
            error: None,
            count: 0,
            current: None,
            stamp: (DocId(u64::MAX), 0, Query::default()),
        }
    }
}

/// The project search panel's state.
pub struct ProjectSearch {
    pub query: Query,
    pub focus: bool,
    pub running: bool,
    pub serial: u64,
    pub result: Option<Result<SearchResult, String>>,
    cancel: Arc<AtomicBool>,
    /// What each match is replaced with (`$1` groups when the search is a regular expression).
    pub replacement: String,
    /// The button was pressed once and waits for a second press, since this rewrites files.
    pub confirm: bool,
    pub replacing: bool,
}

impl Default for ProjectSearch {
    fn default() -> Self {
        ProjectSearch {
            query: Query::default(),
            focus: false,
            running: false,
            serial: 0,
            result: None,
            cancel: Arc::new(AtomicBool::new(false)),
            replacement: String::new(),
            confirm: false,
            replacing: false,
        }
    }
}

/// The quality panel's state: the last analysis of the folder.
pub struct QualityPanel {
    pub running: bool,
    pub serial: u64,
    pub report: Option<codigo_quality::Report>,
    /// The file or folder (relative to the project) the report is about; `None` is all of it.
    pub scope: Option<PathBuf>,
    /// Files done and listed so far, for the panel while it runs.
    pub progress: Arc<codigo_quality::Progress>,
    cancel: Arc<AtomicBool>,
}

impl Default for QualityPanel {
    fn default() -> Self {
        QualityPanel {
            running: false,
            serial: 0,
            report: None,
            scope: None,
            progress: Arc::default(),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

pub struct Project {
    pub root: PathBuf,
    pub explorer: Explorer,
    pub git: Option<GitInfo>,
}

/// The places the caret jumped away from (to another file, or far down the same one), so Go back
/// and Go forward can return to them.
#[derive(Default)]
pub struct Navigation {
    back: Vec<(DocId, usize)>,
    forward: Vec<(DocId, usize)>,
    /// Where the caret was when last looked at.
    at: Option<(DocId, usize)>,
    /// A jump we made ourselves is not recorded as one.
    jumping: bool,
}

/// How many lines away a move has to be to count as a jump worth coming back from.
const JUMP_LINES: usize = 12;
const NAV_LIMIT: usize = 100;

pub struct App {
    pub settings: Settings,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_id: u64,
    /// Big files being read in the background.
    pub opening: Vec<Opening>,
    pub project: Option<Project>,
    /// Language servers and what they reported.
    pub lsp: Hub,
    /// The terminal panel and the run console.
    pub term: crate::terminal_ui::TermPanel,
    /// The debugger: breakpoints, and the session when there is one.
    pub debug: crate::debug_ui::DebugPanel,
    /// Source control: the repository the open folder is in.
    pub vcs: crate::vcs_ui::GitPanel,
    /// GitHub: the account, and the lists the panel shows.
    pub gh: crate::github_ui::GithubPanel,
    /// GitLab: the account, and the lists the panel shows.
    pub gl: crate::gitlab_ui::GitlabPanel,
    pub ai: crate::ai_ui::AiPanel,
    /// Agents outside Código that work in this window.
    pub door: crate::door::Door,
    /// A language-server question waiting for its answer.
    pub query: Option<crate::lsp_ui::InFlight>,
    /// The hover or completion popup next to the caret.
    pub popup: crate::lsp_ui::Popup,
    /// Snippets: the person's own, and the one being filled in.
    pub snippets: crate::snippets_ui::State,
    pub inline: crate::inline_ui::State,
    pub next_edit: crate::nextedit_ui::State,
    pub panel: Panel,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    /// The assistant's island on the right of the editor.
    pub assistant_open: bool,
    pub assistant_width: f32,
    pub overlay: Overlay,
    pub find: Find,
    pub psearch: ProjectSearch,
    pub quality: QualityPanel,
    /// What Cut or Copy picked in the file tree, for Paste.
    pub file_clip: Option<crate::file_ui::Clip>,
    /// The last click was in the explorer, so F2 and Delete are for its selection.
    pub explorer_focus: bool,
    /// Where the explorer's rows were drawn, for drops that arrive from other programs.
    pub drop_zones: crate::file_ui::DropZones,
    pub files: Option<(PathBuf, Arc<Vec<String>>)>,
    /// Stops the walk that lists the folder's files when another folder is opened.
    files_cancel: Arc<AtomicBool>,
    pub closed: Vec<PathBuf>,
    pub toasts: Vec<Toast>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub updates: updates::Runtime,
    /// Home is in front of the open tabs, until something is opened or picked.
    pub home: bool,
    #[cfg(target_os = "linux")]
    menu: Option<crate::linux_menu::GlobalMenu>,
    applied: Option<(Appearance, bool, bool)>,
    /// The fonts installed on this computer, once listed.
    pub fonts: Option<Vec<crate::fonts::Family>>,
    fonts_scanning: bool,
    /// The code font family and zoom that were last handed to egui.
    applied_font: Option<String>,
    applied_scale: Option<f32>,
    decorated: Option<bool>,
    pub focus_editor: bool,
    pub split: Option<Split>,
    pub session_dirty: bool,
    last_session: Instant,
    last_disk_check: Instant,
    /// When `keybindings.json` was last read, to read it again when it changes.
    keymap_stamp: Option<std::time::SystemTime>,
    keymap_read: bool,
    last_edit: Option<Instant>,
    /// Where the caret has been after a long jump, for Go back and Go forward.
    nav: Navigation,
    ctx: egui::Context,
    ignore_close: bool,
    /// A file chooser to open at the start of the next frame.
    pub pending_pick: Option<crate::dialogs::Request>,
    /// Files and folders that reach Código from the file manager after it started (Finder, Open
    /// With, a second launch with a path).
    opener: nodalia_open::Opener,
    /// A file chooser is open on a worker thread.
    pub picking: bool,
}

pub fn mode_for(dark: bool, high_contrast: bool) -> Mode {
    match (dark, high_contrast) {
        (false, false) => Mode::Light,
        (true, false) => Mode::Dark,
        (false, true) => Mode::LightHc,
        (true, true) => Mode::DarkHc,
    }
}

/// Whether `appearance` means dark on this computer now.
pub fn is_dark(appearance: Appearance, ctx: &egui::Context) -> bool {
    match appearance {
        Appearance::System => ctx.theme() == egui::Theme::Dark,
        Appearance::Light => false,
        Appearance::Dark => true,
    }
}

impl App {
    pub fn new(
        egui_ctx: &egui::Context,
        settings: Settings,
        open: &[PathBuf],
        opener: nodalia_open::Opener,
    ) -> App {
        i18n::set(Lang::from_setting(&settings.language));
        // The Engineering suite's type: Arco Técnica for the interface and Arco Mono for the
        // editor and every value, with egui's faces and the system's behind them.
        let mut fonts = nodalia_theme::engineering::font_definitions();
        nodalia_arco::install!(egui, fonts, TECHNICAL);
        egui_ctx.set_fonts(fonts);
        nodalia_theme::engineering::apply_text_styles(egui_ctx);
        let (tx, rx) = channel();
        let wake = egui_ctx.clone();
        opener.set_wake(move || wake.request_repaint());
        // Compiling a grammar's queries costs ~20 ms the first time; do it for
        // the common languages off the UI thread so the first open is instant.
        std::thread::spawn(|| {
            for id in [
                "rust",
                "javascript",
                "typescript",
                "python",
                "json",
                "markdown",
                "toml",
                "html",
                "css",
            ] {
                if let Some(def) = codigo_syntax::find(id) {
                    let _ = def.grammar();
                }
            }
        });
        let lsp = {
            let ctx = egui_ctx.clone();
            Hub::new(settings.language_servers, move || ctx.request_repaint())
        };
        let mut app = App {
            settings,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            opening: Vec::new(),
            project: None,
            lsp,
            term: crate::terminal_ui::TermPanel::default(),
            debug: crate::debug_ui::DebugPanel::default(),
            vcs: crate::vcs_ui::GitPanel::default(),
            gh: crate::github_ui::GithubPanel::default(),
            gl: crate::gitlab_ui::GitlabPanel::default(),
            ai: crate::ai_ui::AiPanel::default(),
            door: crate::door::Door::new(),
            query: None,
            popup: crate::lsp_ui::Popup::None,
            snippets: crate::snippets_ui::State::new(),
            inline: crate::inline_ui::State::default(),
            next_edit: crate::nextedit_ui::State::default(),
            panel: Panel::Explorer,
            sidebar_visible: true,
            sidebar_width: 300.0,
            assistant_open: false,
            assistant_width: 380.0,
            overlay: Overlay::None,
            find: Find::default(),
            psearch: ProjectSearch::default(),
            quality: QualityPanel::default(),
            file_clip: None,
            explorer_focus: false,
            drop_zones: crate::file_ui::DropZones::default(),
            files: None,
            files_cancel: Arc::new(AtomicBool::new(false)),
            closed: Vec::new(),
            toasts: Vec::new(),
            tx,
            rx,
            updates: updates::Runtime::default(),
            #[cfg(target_os = "linux")]
            menu: crate::linux_menu::install(
                egui_ctx,
                std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()),
            ),
            applied: None,
            fonts: None,
            fonts_scanning: false,
            applied_font: Some(String::new()),
            applied_scale: None,
            decorated: None,
            focus_editor: true,
            split: None,
            session_dirty: false,
            last_session: Instant::now(),
            last_disk_check: Instant::now(),
            keymap_stamp: None,
            keymap_read: false,
            last_edit: None,
            nav: Navigation::default(),
            ctx: egui_ctx.clone(),
            ignore_close: false,
            home: false,
            pending_pick: None,
            opener,
            picking: false,
        };
        app.apply_appearance(egui_ctx);
        crate::github_ui::init(&mut app);
        if app.settings.check_updates {
            app.updates.start(false);
        }
        app.restore(SessionState::load());
        // Launched on its own, Código shows Home over the restored tabs; a file or folder named by
        // the person opens straight away.
        app.home = app.settings.start_on_home && open.is_empty();
        for path in open {
            app.open_from_path(path);
        }
        // With nothing to show, Home is the only useful screen, whatever the setting says.
        app.home |= !app.has_work();
        app
    }

    /// A folder becomes the project, a file opens in a tab; anything else is ignored.
    fn open_from_path(&mut self, path: &Path) {
        if path.is_dir() {
            self.open_project(path.to_path_buf(), true);
        } else if path.is_file() {
            self.open_path(path, None, true);
        }
    }

    /// Opens what the file manager handed over since the last frame, and brings the window
    /// forward.
    fn open_from_file_manager(&mut self, ctx: &egui::Context) {
        let paths = self.opener.take_files();
        if paths.is_empty() {
            return;
        }
        // Focus alone is ignored while the window is minimized.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        for path in &paths {
            self.open_from_path(path);
        }
    }

    pub fn ndl_controls(&self) -> bool {
        chrome::draws_frame(self.settings.native_window_controls)
    }

    /// The colours to draw with, following the system theme when asked to.
    pub fn look(&self, ctx: &egui::Context) -> (Look, Mode) {
        let mode = mode_for(
            is_dark(self.settings.appearance, ctx),
            self.settings.high_contrast,
        );
        (
            Look::new(nodalia_theme::engineering::palette(mode, Accent::Codigo)),
            mode,
        )
    }

    fn apply_appearance(&mut self, ctx: &egui::Context) {
        let key = (
            self.settings.appearance,
            self.settings.high_contrast,
            self.settings.reduced_motion,
        );
        if self.applied == Some(key) {
            return;
        }
        self.applied = Some(key);
        let appearance = |dark: bool| NdlAppearance {
            mode: mode_for(dark, self.settings.high_contrast),
            accent: Accent::Codigo,
            reduced_motion: self.settings.reduced_motion,
            ..NdlAppearance::default()
        };
        nodalia_theme::engineering::apply(
            ctx,
            &appearance(self.settings.appearance == Appearance::Dark),
            self.settings.appearance == Appearance::System,
        );
    }

    /// List the installed fonts off the window thread, once.
    pub fn scan_fonts(&mut self) {
        if self.fonts.is_some() || self.fonts_scanning {
            return;
        }
        self.fonts_scanning = true;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Fonts(crate::fonts::scan()));
            ctx.request_repaint();
        });
    }

    /// Hand egui the code font and the zoom the settings ask for, when they changed.
    fn apply_fonts_and_scale(&mut self, ctx: &egui::Context) {
        let scale = self.settings.ui_scale;
        if self.applied_scale != Some(scale) {
            self.applied_scale = Some(scale);
            ctx.set_zoom_factor(scale);
        }
        let family = self.settings.font_family.clone();
        if self.applied_font.as_deref() == Some(family.as_str()) {
            return;
        }
        if family.is_empty() {
            crate::fonts::install(ctx, "", &[]);
            self.applied_font = Some(family);
            return;
        }
        self.scan_fonts();
        let Some(known) = self.fonts.clone() else {
            return;
        };
        self.applied_font = Some(family.clone());
        if !crate::fonts::install(ctx, &family, &known) {
            self.toast(trf("The font {} could not be loaded.", &[&family]));
        }
    }

    pub fn sender(&self) -> Sender<Msg> {
        self.tx.clone()
    }

    pub fn egui_ctx(&self) -> &egui::Context {
        &self.ctx
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        let now = self.ctx.input(|i| i.time);
        self.toasts.push(Toast {
            text: text.into(),
            until: now + 4.0,
        });
        self.ctx.request_repaint();
    }

    pub fn save_settings(&mut self) {
        if let Some(path) = Settings::file() {
            if self.settings.save_to(&path).is_err() {
                self.toast(tr("Could not save the preferences."));
            }
        }
        self.sync_blame();
        self.follow_settings();
    }

    /// Bring what is already open in line with the preferences.
    fn follow_settings(&mut self) {
        let prefs = self.settings.document_prefs();
        for tab in &mut self.tabs {
            tab.doc.set_prefs(prefs);
        }
        if let Some(project) = self.project.as_mut() {
            project.explorer.set_filter(
                self.settings.show_hidden_files,
                self.settings.show_ignored_files,
            );
        }
    }

    /// Read blame for the files that have none yet when it is on, and drop it when it is off.
    fn sync_blame(&mut self) {
        if !self.settings.blame {
            for tab in &mut self.tabs {
                tab.view.blame = None;
            }
            return;
        }
        let missing: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter(|t| t.view.blame.is_none())
            .filter_map(|t| t.doc.path().map(Path::to_path_buf))
            .collect();
        for path in missing {
            self.load_blame(&path);
        }
    }

    // --- Session -------------------------------------------------------------------------------

    fn restore(&mut self, session: SessionState) {
        self.sidebar_visible = session.sidebar_visible;
        self.sidebar_width = session.sidebar_width;
        self.assistant_open = session.assistant_open;
        self.assistant_width = session.assistant_width;
        if let Some(root) = session.project.filter(|p| p.is_dir()) {
            self.open_project(root, false);
        }
        for path in &session.tabs {
            if path.is_file() {
                let _ = self.open_path(path, None, false);
            }
        }
        self.active = session.active.min(self.tabs.len().saturating_sub(1));
    }

    fn snapshot(&self) -> SessionState {
        SessionState {
            project: self.project.as_ref().map(|p| p.root.clone()),
            tabs: self
                .tabs
                .iter()
                .filter_map(|t| t.doc.path().map(Path::to_path_buf))
                .collect(),
            active: self.active,
            sidebar_visible: self.sidebar_visible,
            sidebar_width: self.sidebar_width,
            assistant_open: self.assistant_open,
            assistant_width: self.assistant_width,
        }
    }

    fn save_session(&mut self) {
        let _ = self.snapshot().save();
        self.session_dirty = false;
        self.last_session = Instant::now();
    }

    // --- Documents -----------------------------------------------------------------------------

    fn new_id(&mut self) -> DocId {
        let id = DocId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_doc(&self) -> Option<&Document> {
        self.active_tab().map(|t| &t.doc)
    }

    pub fn new_file(&mut self) {
        self.home = false;
        let id = self.new_id();
        let mut view = editor::View::new();
        view.reveal = true;
        let mut doc = Document::untitled(id);
        doc.set_prefs(self.settings.document_prefs());
        self.tabs.push(Tab { doc, view });
        self.active = self.tabs.len() - 1;
        self.focus_editor = true;
        self.session_dirty = true;
    }

    pub fn error_text(e: &OpenError) -> String {
        match e {
            OpenError::Io(_) => tr("The file could not be read.").to_owned(),
            OpenError::Binary => {
                tr("This looks like a binary file, so it was not opened.").to_owned()
            }
            OpenError::NotUtf8 => tr("This file is not UTF-8 text.").to_owned(),
            OpenError::TooLarge => {
                tr("The file is too large to open (the limit is 64 MB).").to_owned()
            }
        }
    }

    /// Open a file in a tab, or switch to it when it is already open. `line` is 0-based. A big
    /// file is read on a worker thread and gets its tab when it is ready; the return value then
    /// only says it was started.
    pub fn open_path(&mut self, path: &Path, line: Option<usize>, focus: bool) -> bool {
        self.home = false;
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(i) = self.tabs.iter().position(|t| {
            t.doc.path().is_some_and(|p| {
                std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()) == path
            })
        }) {
            self.active = i;
        } else if self.opening.iter().any(|o| o.path == path) {
            // Already on its way; the latest request decides where the caret goes.
            for o in self.opening.iter_mut().filter(|o| o.path == path) {
                o.line = line;
                o.focus = focus;
            }
            return true;
        } else {
            let id = self.new_id();
            let big =
                std::fs::metadata(&path).is_ok_and(|m| read_in_background(m.len(), file_flags(&m)));
            if big {
                let job = Opening {
                    id,
                    path: path.clone(),
                    line,
                    focus,
                };
                self.opening.push(job.clone());
                let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                let spawned = std::thread::Builder::new()
                    .name("codigo-open".into())
                    .spawn(move || {
                        let result = Document::open(job.id, &job.path);
                        let _ = tx.send(Msg::Opened(job, Box::new(result)));
                        ctx.request_repaint();
                    });
                if spawned.is_err() {
                    self.opening.retain(|o| o.id != id);
                    self.toast(tr("The file could not be read."));
                    return false;
                }
                return true;
            }
            match Document::open(id, &path) {
                Ok(doc) => self.add_tab(doc),
                Err(e) => return self.open_failed(&path, &e),
            }
        }
        self.after_open(&path, line, focus);
        true
    }

    fn add_tab(&mut self, mut doc: Document) {
        doc.set_prefs(self.settings.document_prefs());
        let path = doc.path().map(Path::to_path_buf);
        self.tabs.push(Tab {
            doc,
            view: editor::View::new(),
        });
        self.active = self.tabs.len() - 1;
        if let Some(path) = path {
            self.load_marks(path);
        }
    }

    fn open_failed(&mut self, path: &Path, e: &OpenError) -> bool {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        self.toast(format!("{name}: {}", App::error_text(e)));
        false
    }

    fn after_open(&mut self, path: &Path, line: Option<usize>, focus: bool) {
        if let Some(project) = self.project.as_mut() {
            if path.starts_with(&project.root) {
                project.explorer.reveal(path);
            }
        }
        if let Some(line) = line {
            self.go_to_line(line);
        }
        if focus {
            self.focus_editor = true;
        }
        self.session_dirty = true;
    }

    /// A file read in the background arrived.
    fn opened(&mut self, job: Opening, result: Result<Document, OpenError>) {
        // The latest request for the file may have changed where the caret goes.
        let job = self
            .opening
            .iter()
            .find(|o| o.id == job.id)
            .cloned()
            .unwrap_or(job);
        self.opening.retain(|o| o.id != job.id);
        let (line, focus) = (job.line, job.focus);
        match result {
            Ok(doc) => {
                if self.tabs.iter().any(|t| t.doc.path() == doc.path()) {
                    return;
                }
                // A tab restored from the last session must not pull you away from the one
                // you are looking at.
                let keep = (!focus && !self.tabs.is_empty()).then_some(self.active);
                self.add_tab(doc);
                if let Some(active) = keep {
                    self.active = active;
                }
                self.after_open(&job.path, line, focus);
            }
            Err(e) => {
                self.open_failed(&job.path, &e);
            }
        }
    }

    /// Put the caret at the start of a 0-based line, selecting nothing.
    pub fn go_to_line(&mut self, line: usize) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.doc.navigate(|b| {
                let line = line.min(b.line_count().saturating_sub(1));
                b.set_cursor(b.line_start(line));
            });
            tab.view.reveal = true;
        }
    }

    pub fn select_range(&mut self, line: usize, start: usize, end: usize) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.doc.navigate(|b| {
                let line = line.min(b.line_count().saturating_sub(1));
                let base = b.line_start(line);
                let text = b.line_text(line);
                let to_char = |byte: usize| {
                    text.get(..byte.min(text.len()))
                        .map_or(0, |s| s.chars().count())
                };
                let (a, z) = (base + to_char(start), base + to_char(end));
                b.set_selections(codigo_text::Selections::single(Selection::new(a, z)));
            });
            tab.view.reveal = true;
        }
    }

    pub fn save_tab(&mut self, index: usize) -> bool {
        let trim = self.settings.trim_trailing_whitespace_on_save;
        let newline = self.settings.insert_final_newline_on_save;
        let Some(tab) = self.tabs.get_mut(index) else {
            return false;
        };
        if tab.doc.path().is_none() {
            let name = tab.doc.file_name().unwrap_or_else(|| "untitled.txt".into());
            // The chooser opens on the next frame; the file is saved when a name comes back.
            let id = tab.doc.id();
            let mut req = crate::dialogs::Request::new(crate::dialogs::Purpose::SaveAs(id));
            req.name = Some(name);
            req.dir = self.project.as_ref().map(|p| p.root.clone());
            crate::dialogs::request(self, req);
            return false;
        }
        tab.doc.tidy(trim, newline);
        match tab.doc.save() {
            Ok(()) => {
                let saved = tab.doc.path().map(Path::to_path_buf);
                if let Some(p) = &saved {
                    self.lsp.saved(p);
                    self.load_marks(p.clone());
                }
                self.refresh_git();
                true
            }
            Err(e) => {
                self.toast(Self::save_error(&e));
                false
            }
        }
    }

    /// Reopen the active file as `charset`, or save it in `charset` from now on.
    pub fn use_encoding(&mut self, charset: codigo_text::Charset, save: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if save {
            match tab.doc.save_with(charset) {
                Ok(()) => {
                    let name = charset.label();
                    self.toast(trf("Saved as {}.", &[name]));
                }
                Err(e) => self.toast(Self::save_error(&e)),
            }
        } else if tab.doc.buffer().is_dirty() {
            self.toast(tr(
                "Save the file, or close it without saving, to reopen it in another encoding.",
            ));
        } else {
            match tab.doc.reopen_as(charset) {
                Ok(()) => {
                    tab.view.reveal = true;
                    let name = charset.label();
                    self.toast(trf("Reopened as {}.", &[name]));
                }
                Err(e) => self.toast(Self::error_text(&e)),
            }
        }
    }

    pub fn save_error(e: &SaveError) -> String {
        match e {
            SaveError::NoPath => tr("This document has no file yet.").to_owned(),
            SaveError::Io(_) => tr("The file could not be saved.").to_owned(),
            SaveError::Unmappable(c) => trf(
                "This encoding cannot write the character {}. Nothing was saved.",
                &[&c.to_string()],
            ),
        }
    }

    pub fn save_as(&mut self, index: usize, path: &Path) -> bool {
        let trim = self.settings.trim_trailing_whitespace_on_save;
        let newline = self.settings.insert_final_newline_on_save;
        let Some(tab) = self.tabs.get_mut(index) else {
            return false;
        };
        tab.doc.tidy(trim, newline);
        let old = tab.doc.path().map(Path::to_path_buf);
        match tab.doc.save_as(path) {
            Ok(()) => {
                if let Some(old) = old.filter(|o| o != path) {
                    self.lsp.closed(&old);
                }
                self.load_marks(path.to_path_buf());
                self.session_dirty = true;
                self.refresh_git();
                true
            }
            Err(e) => {
                self.toast(Self::save_error(&e));
                false
            }
        }
    }

    pub fn save_all(&mut self) -> bool {
        let dirty: Vec<usize> = (0..self.tabs.len())
            .filter(|i| self.tabs.get(*i).is_some_and(|t| t.doc.is_dirty()))
            .collect();
        dirty.into_iter().all(|i| self.save_tab(i))
    }

    pub fn dirty_tabs(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|i| self.tabs.get(*i).is_some_and(|t| t.doc.is_dirty()))
            .collect()
    }

    /// Close a tab without asking.
    pub fn close_tab_now(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        if let Some(p) = tab.doc.path() {
            self.lsp.closed(p);
            self.closed.push(p.to_path_buf());
            self.closed.truncate(20);
        }
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self
                .active
                .saturating_sub(1)
                .min(self.tabs.len().saturating_sub(1));
        }
        self.focus_editor = true;
        self.session_dirty = true;
        self.home |= !self.has_work();
    }

    /// Close a tab, asking first when it has unsaved edits.
    pub fn close_tab(&mut self, index: usize) {
        if self.tabs.get(index).is_some_and(|t| t.doc.is_dirty()) {
            self.overlay = Overlay::Confirm(crate::overlays::Confirm::Close(vec![index]));
        } else {
            self.close_tab_now(index);
        }
    }

    pub fn close_many(&mut self, indices: Vec<usize>) {
        let dirty: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|i| self.tabs.get(*i).is_some_and(|t| t.doc.is_dirty()))
            .collect();
        if dirty.is_empty() {
            let mut sorted = indices;
            sorted.sort_unstable_by(|a, b| b.cmp(a));
            for i in sorted {
                self.close_tab_now(i);
            }
        } else {
            self.overlay = Overlay::Confirm(crate::overlays::Confirm::Close(indices));
        }
    }

    // --- Project -------------------------------------------------------------------------------

    pub fn open_project(&mut self, root: PathBuf, save: bool) {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        self.settings.remember_project(&root);
        self.home = false;
        if save {
            self.save_settings();
        }
        self.files = None;
        self.files_cancel.store(true, Ordering::Relaxed);
        self.psearch = ProjectSearch::default();
        self.quality
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.quality = QualityPanel::default();
        self.project = Some(Project {
            explorer: Explorer::new(root.clone(), {
                let ctx = self.ctx.clone();
                Arc::new(move || ctx.request_repaint())
            }),
            root: root.clone(),
            git: None,
        });
        self.follow_settings();
        self.sidebar_visible = true;
        self.panel = Panel::Explorer;
        self.vcs = crate::vcs_ui::GitPanel::default();
        self.gh.repo = None;
        crate::gitlab_ui::set_origin(self, None);
        self.refresh_git();
        crate::vcs_ui::refresh(self);
        self.list_files();
        self.session_dirty = true;
    }

    pub fn close_project(&mut self) {
        self.quality
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.quality = QualityPanel::default();
        self.project = None;
        self.files = None;
        self.files_cancel.store(true, Ordering::Relaxed);
        self.session_dirty = true;
        self.home |= !self.has_work();
    }

    pub fn refresh_git(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let info = ws::git_status(&root);
            let _ = tx.send(Msg::Git(root, info));
            ctx.request_repaint();
        });
    }

    /// Read a file's changed lines from git on a worker thread: `git diff` on a big repository
    /// takes long enough to be felt, so the window never waits for it.
    pub fn load_marks(&self, path: PathBuf) {
        self.load_blame(&path);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let marks = ws::line_changes(&path);
            let _ = tx.send(Msg::Marks(path, marks));
            ctx.request_repaint();
        });
    }

    /// Read who last changed each line, when blame is on. A file git does not track, or a
    /// folder that is no repository, simply shows nothing.
    pub fn load_blame(&self, path: &Path) {
        if !self.settings.blame {
            return;
        }
        let Some(revision) = self
            .tabs
            .iter()
            .find(|t| t.doc.path() == Some(path))
            .map(|t| t.doc.buffer().revision())
        else {
            return;
        };
        let (tx, ctx, path) = (self.tx.clone(), self.ctx.clone(), path.to_path_buf());
        std::thread::spawn(move || {
            let lines = path
                .parent()
                .and_then(codigo_git::Repo::discover)
                .and_then(|repo| {
                    let rel = path.strip_prefix(repo.root()).ok()?.to_str()?.to_owned();
                    repo.blame(&rel).ok()
                })
                .unwrap_or_default();
            let _ = tx.send(Msg::Blame(path, revision, lines));
            ctx.request_repaint();
        });
    }

    /// Turn blame on or off and read it for the open files.
    pub fn toggle_blame(&mut self) {
        self.settings.blame = !self.settings.blame;
        self.save_settings();
    }

    /// A file the assistant wrote: an open copy reads the new text (or is flagged when it has
    /// edits of its own), so what is on screen is what is on disk.
    pub fn file_written_by_assistant(&mut self, path: &Path) {
        let mut reloaded = false;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.doc.path() == Some(path)) {
            if tab.doc.is_dirty() {
                tab.doc.conflict = true;
            } else {
                reloaded = tab.doc.reload().is_ok();
            }
        }
        if reloaded {
            self.load_marks(path.to_path_buf());
        }
    }

    /// The assistant finished and may have made or removed files: list the folder again.
    pub fn project_changed_by_assistant(&mut self) {
        if let Some(p) = &mut self.project {
            p.explorer.refresh();
        }
        self.list_files();
        self.refresh_git();
    }

    pub fn list_files(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        // A walk of the folder that was open before has nothing left to say.
        self.files_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.files_cancel = cancel.clone();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let files = ws::list_files(&root, 200_000, &cancel)
                .into_iter()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect();
            let _ = tx.send(Msg::Files(root, files));
            ctx.request_repaint();
        });
    }

    pub fn run_project_search(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        self.psearch
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if self.psearch.query.pattern.is_empty() {
            self.psearch.result = None;
            self.psearch.running = false;
            return;
        }
        self.psearch.serial += 1;
        let serial = self.psearch.serial;
        let cancel = Arc::new(AtomicBool::new(false));
        self.psearch.cancel = cancel.clone();
        self.psearch.running = true;
        let options = SearchOptions::new(self.psearch.query.clone());
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = ws::search(&root, &options, &cancel).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Search(serial, result));
            ctx.request_repaint();
        });
    }

    /// Replace every match of the project search in the files on disk, off the UI thread. Files
    /// open with unsaved changes are left alone and reported.
    pub fn replace_in_project(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if self.psearch.query.pattern.is_empty() || self.psearch.replacing {
            return;
        }
        self.psearch.replacing = true;
        self.psearch.confirm = false;
        let options = SearchOptions::new(self.psearch.query.clone());
        let replacement = self.psearch.replacement.clone();
        let skip: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter(|t| t.doc.is_dirty())
            .filter_map(|t| t.doc.path().map(Path::to_path_buf))
            .collect();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let result = ws::replace_in_files(&root, &options, &replacement, &skip, &cancel);
            let _ = tx.send(Msg::Replaced(result));
            ctx.request_repaint();
        });
    }

    fn finish_replace(&mut self, result: Result<ws::ReplaceSummary, String>) {
        self.psearch.replacing = false;
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        match result {
            Err(e) => self.toast(e),
            Ok(summary) => {
                // Open files that were rewritten read the new text, so what is on screen is
                // what is on disk.
                for rel in &summary.files {
                    let path = root.join(rel);
                    if let Some(tab) = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.doc.path() == Some(path.as_path()))
                    {
                        let _ = tab.doc.reload();
                    }
                }
                let mut message = trf(
                    "Replaced {} matches in {} files.",
                    &[
                        &summary.replacements.to_string(),
                        &summary.files.len().to_string(),
                    ],
                );
                if !summary.skipped.is_empty() {
                    message.push(' ');
                    message.push_str(&trf(
                        "{} files were left alone: they have unsaved changes or are not UTF-8.",
                        &[&summary.skipped.len().to_string()],
                    ));
                }
                self.toast(message);
                self.run_project_search();
            }
        }
    }

    /// Analyse just `scope` (a file or folder of the project, relative to it), or all of it for
    /// `None`, and show the Quality panel.
    pub fn run_quality_scoped(&mut self, scope: Option<PathBuf>) {
        if self.project.is_none() {
            return;
        }
        self.quality.scope = scope;
        self.panel = Panel::Quality;
        self.sidebar_visible = true;
        self.run_quality();
    }

    /// Analyse the folder for quality and security problems, off the UI thread.
    pub fn run_quality(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        self.quality
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.quality.serial += 1;
        let serial = self.quality.serial;
        let cancel = Arc::new(AtomicBool::new(false));
        self.quality.cancel = cancel.clone();
        self.quality.running = true;
        let progress = Arc::new(codigo_quality::Progress::default());
        self.quality.progress = progress.clone();
        let scope = self.quality.scope.clone().unwrap_or_default();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            // Whatever happens inside, the panel gets an answer: a stuck "Analyzing…" is worse
            // than an incomplete report.
            let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                codigo_quality::analyze_scope(&root, &scope, &cancel, &progress)
            }))
            .unwrap_or_else(|_| codigo_quality::Report {
                truncated: true,
                ..Default::default()
            });
            let _ = tx.send(Msg::Quality(serial, report));
            ctx.request_repaint();
        });
    }

    /// Keep the language servers in step with the open files and read what they reported.
    fn sync_language_servers(&mut self) {
        self.lsp.set_enabled(self.settings.language_servers);
        self.lsp
            .set_root(self.project.as_ref().map(|p| p.root.clone()));
        for tab in &self.tabs {
            self.lsp.sync(&tab.doc);
        }
        self.lsp.poll();
        let generation = self.lsp.generation();
        for tab in &mut self.tabs {
            let key = (generation, tab.doc.buffer().revision());
            if tab.view.diagnostics_key != Some(key) {
                tab.view.diagnostics = self.lsp.marks(&tab.doc);
                tab.view.diagnostics_key = Some(key);
            }
        }
        if self.lsp.has_pending_changes() {
            self.ctx.request_repaint_after(Hub::sync_interval());
        }
    }

    fn poll(&mut self) {
        if let Some(p) = self.project.as_mut() {
            p.explorer.poll();
        }
        crate::debug_ui::poll(self);
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Files(root, files) => {
                    if self.project.as_ref().is_some_and(|p| p.root == root) {
                        self.files = Some((root, Arc::new(files)));
                    }
                }
                Msg::Opened(job, result) => self.opened(job, *result),
                Msg::Vcs(msg) => crate::vcs_ui::on_msg(self, msg),
                Msg::Gh(msg) => crate::github_ui::on_msg(self, msg),
                Msg::Gl(msg) => crate::gitlab_ui::on_msg(self, msg),
                Msg::Ai(msg) => crate::ai_ui::on_msg(self, msg),
                Msg::Pick(reply) => crate::dialogs::on_reply(self, reply),
                Msg::Fonts(list) => {
                    self.fonts_scanning = false;
                    self.fonts = Some(list);
                }
                Msg::Marks(path, marks) => {
                    for tab in &mut self.tabs {
                        if tab.doc.path() == Some(path.as_path()) {
                            tab.view.marks = marks.clone();
                        }
                    }
                }
                Msg::Blame(path, revision, lines) => {
                    for tab in &mut self.tabs {
                        if tab.doc.path() == Some(path.as_path()) {
                            tab.view.blame = Some(std::sync::Arc::new((revision, lines.clone())));
                        }
                    }
                }
                Msg::Git(root, info) => {
                    if let Some(p) = self.project.as_mut().filter(|p| p.root == root) {
                        p.git = info;
                    }
                }
                Msg::Quality(serial, report) => {
                    if serial == self.quality.serial {
                        self.quality.running = false;
                        self.quality.report = Some(report);
                    }
                }
                Msg::FileOp(done) => crate::file_ui::on_done(self, done),
                Msg::DebugSpec(serial, spec) => crate::debug_ui::launch(self, serial, spec),
                Msg::DebugAsk(serial, note) => crate::debug_ui::ask(self, serial, note),
                Msg::Search(serial, result) => {
                    if serial == self.psearch.serial {
                        self.psearch.running = false;
                        self.psearch.result = Some(result);
                    }
                }
                Msg::Replaced(result) => self.finish_replace(result),
            }
        }
    }

    /// Whether something is open for Home to go back to.
    pub fn has_work(&self) -> bool {
        self.project.is_some() || !self.tabs.is_empty() || !self.opening.is_empty()
    }

    /// Whether `cmd` shows or hides a panel that is showing now.
    fn panel_shown(&self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::ToggleSidebar => self.sidebar_visible,
            Cmd::ToggleAssistant => self.assistant_open,
            Cmd::ToggleTerminal => self.term.open,
            _ => false,
        }
    }

    // --- Commands ------------------------------------------------------------------------------

    pub fn run(&mut self, ctx: &egui::Context, cmd: Cmd) {
        use Cmd::*;
        if self.home && !keeps_home(cmd) {
            self.home = false;
            // Home hides the panels: asking for one that waits behind it shows it, not the reverse.
            if self.panel_shown(cmd) {
                return;
            }
        }
        match cmd {
            NewFile => self.new_file(),
            OpenFile => {
                let mut req = crate::dialogs::Request::new(crate::dialogs::Purpose::OpenFiles);
                req.dir = self.project.as_ref().map(|p| p.root.clone());
                crate::dialogs::request(self, req);
            }
            OpenFolder => {
                let mut req = crate::dialogs::Request::new(crate::dialogs::Purpose::OpenFolder);
                req.dir = self
                    .project
                    .as_ref()
                    .and_then(|p| p.root.parent().map(Path::to_path_buf));
                crate::dialogs::request(self, req);
            }
            Save => {
                let i = self.active;
                self.save_tab(i);
            }
            SaveAs => {
                let i = self.active;
                if let Some((name, id)) = self
                    .tabs
                    .get(i)
                    .and_then(|t| Some((t.doc.file_name()?, t.doc.id())))
                {
                    let mut req = crate::dialogs::Request::new(crate::dialogs::Purpose::SaveAs(id));
                    req.name = Some(name);
                    req.dir = self.project.as_ref().map(|p| p.root.clone());
                    crate::dialogs::request(self, req);
                } else {
                    self.save_tab(i);
                }
            }
            SaveAll => {
                self.save_all();
            }
            CloseTab => {
                let i = self.active;
                self.close_tab(i);
            }
            CloseOtherTabs => {
                let keep = self.active;
                let others: Vec<usize> = (0..self.tabs.len()).filter(|i| *i != keep).collect();
                self.close_many(others);
            }
            CloseAllTabs => {
                let all: Vec<usize> = (0..self.tabs.len()).collect();
                self.close_many(all);
            }
            ReopenClosedTab => {
                while let Some(path) = self.closed.pop() {
                    if path.is_file() {
                        self.open_path(&path, None, true);
                        break;
                    }
                }
            }
            RevealInFiles => {
                if let Some(path) = self
                    .active_doc()
                    .and_then(|d| d.path().map(Path::to_path_buf))
                {
                    if let Some(dir) = path.parent() {
                        ctx.open_url(egui::OpenUrl::new_tab(format!("file://{}", dir.display())));
                    }
                }
            }
            Quit => self.request_quit(ctx),

            Undo => self.edit(|b| b.undo()),
            Redo => self.edit(|b| b.redo()),
            Cut | Copy => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    let text = tab.doc.buffer().selected_text(true);
                    ctx.copy_text(text);
                    if cmd == Cut {
                        if tab.doc.buffer().selections().iter().all(|s| s.is_empty()) {
                            tab.doc.apply(codigo_text::Buffer::delete_lines);
                        } else {
                            tab.doc.apply(|b| b.insert_text(""));
                        }
                    }
                }
            }
            Paste => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
            Find => self.open_find(false),
            Replace => self.open_find(true),
            AnalyzeProject => {
                if self.project.is_some() {
                    self.run_quality_scoped(None);
                } else {
                    self.toast(tr("Open a folder first."));
                }
            }
            FindNext => self.find_step(true),
            FindPrevious => self.find_step(false),
            FindInProject => {
                if self.project.is_some() {
                    self.panel = Panel::Search;
                    self.sidebar_visible = true;
                    self.psearch.focus = true;
                    let selected = self
                        .active_tab()
                        .map(|t| t.doc.buffer().selected_text(false))
                        .filter(|s| !s.is_empty() && !s.contains('\n'));
                    if let Some(s) = selected {
                        self.psearch.query.pattern = s;
                        self.run_project_search();
                    }
                } else {
                    self.toast(tr("Open a folder first."));
                }
            }
            ToggleLineComment => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if let Some(token) = tab.doc.language().line_comment {
                        tab.doc.apply(|b| b.toggle_line_comment(token));
                    } else {
                        self.toast(tr("This language has no line comments."));
                    }
                }
            }
            Indent => self.edit(|b| b.indent()),
            Outdent => self.edit(|b| b.outdent()),
            MoveLineUp => self.edit(|b| b.move_lines(true)),
            MoveLineDown => self.edit(|b| b.move_lines(false)),
            DuplicateLineUp => self.edit(|b| b.duplicate_lines(true)),
            DuplicateLineDown => self.edit(|b| b.duplicate_lines(false)),
            DeleteLine => self.edit(|b| b.delete_lines()),
            JoinLines => self.edit(|b| b.join_lines()),
            OpenLineBelow => self.edit(|b| b.open_line(true)),
            OpenLineAbove => self.edit(|b| b.open_line(false)),
            TrimTrailingWhitespace => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.doc.tidy(true, false);
                }
            }

            ConvertToLf | ConvertToCrlf => {
                let ending = if cmd == ConvertToLf {
                    codigo_text::LineEnding::Lf
                } else {
                    codigo_text::LineEnding::CrLf
                };
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    if !tab.doc.navigate(|b| b.convert_line_ending(ending)) {
                        self.toast(trf("The file already uses {}.", &[ending.label()]));
                    }
                }
            }
            IndentWithSpaces | IndentWithTabs => {
                let to = if cmd == IndentWithTabs {
                    codigo_text::Indent::Tabs
                } else {
                    match self.active_doc().map(|d| d.buffer().indent) {
                        Some(codigo_text::Indent::Spaces(n)) => codigo_text::Indent::Spaces(n),
                        _ => codigo_text::Indent::Spaces(4),
                    }
                };
                self.edit(|b| b.convert_indentation(to));
            }
            UpperCase => self.edit(|b| b.change_case(codigo_text::CaseChange::Upper)),
            LowerCase => self.edit(|b| b.change_case(codigo_text::CaseChange::Lower)),
            TitleCase => self.edit(|b| b.change_case(codigo_text::CaseChange::Title)),
            SortLinesAscending => self.edit(|b| b.sort_lines(codigo_text::LineOrder::Ascending)),
            SortLinesDescending => self.edit(|b| b.sort_lines(codigo_text::LineOrder::Descending)),
            ReverseLines => self.edit(|b| b.sort_lines(codigo_text::LineOrder::Reverse)),
            RemoveDuplicateLines => self.edit(|b| b.remove_duplicate_lines()),
            TransposeCharacters => self.edit(|b| b.transpose_chars()),
            ExpandSelection => self.expand_selection(),
            ShrinkSelection => self.shrink_selection(),
            GoToBracket => self.select(|b| b.go_to_matching_bracket(false)),
            Fold => self.fold_at_caret(true),
            Unfold => self.fold_at_caret(false),
            FoldAll => self.fold_all(true),
            UnfoldAll => self.fold_all(false),
            GoBack => self.navigate_history(true),
            GoForward => self.navigate_history(false),

            SelectAll => self.select(|b| b.select_all()),
            SelectLine => self.select(|b| b.select_lines()),
            SelectNextOccurrence => self.select(|b| b.select_next_occurrence()),
            SelectAllOccurrences => self.select(|b| b.select_all_occurrences()),
            AddCursorAbove => self.select(|b| b.add_cursor_vertical(true)),
            AddCursorBelow => self.select(|b| b.add_cursor_vertical(false)),
            CollapseSelections => self.select(|b| b.collapse_selections()),

            CommandPalette => self.overlay = Overlay::palette(),
            ToggleSidebar => {
                self.sidebar_visible = !self.sidebar_visible;
                self.session_dirty = true;
            }
            ToggleAssistant => {
                self.assistant_open = !self.assistant_open;
                self.ai.focus = self.assistant_open;
                self.session_dirty = true;
            }
            ToggleWordWrap => {
                self.settings.word_wrap = !self.settings.word_wrap;
                self.save_settings();
            }
            ToggleWhitespace => {
                self.settings.show_whitespace = !self.settings.show_whitespace;
                self.save_settings();
            }
            ToggleSplit => {
                self.split = match (self.split.take(), self.tabs.get(self.active)) {
                    (None, Some(tab)) => {
                        let mut twin = editor::View::new();
                        twin.pane = 1;
                        Some(Split {
                            left: tab.doc.id(),
                            right: tab.doc.id(),
                            right_focused: false,
                            twin,
                        })
                    }
                    _ => None,
                };
                self.focus_editor = true;
            }
            ToggleMinimap => {
                self.settings.minimap = !self.settings.minimap;
                self.save_settings();
            }
            ZoomIn => self.zoom(1.0),
            ZoomOut => self.zoom(-1.0),
            ZoomReset => {
                self.settings.font_size = 14.0;
                self.save_settings();
            }
            ShowProblems => {
                self.sidebar_visible = true;
                self.panel = Panel::Problems;
            }
            FocusEditor => self.focus_editor = true,
            FocusExplorer => {
                if self.project.is_some() {
                    self.sidebar_visible = true;
                    self.panel = Panel::Explorer;
                } else {
                    self.toast(tr("Open a folder first."));
                }
            }
            OpenRecent => {
                if self.settings.recent_projects.is_empty() {
                    self.toast(tr("There are no recent folders yet."));
                } else {
                    self.overlay = Overlay::recent();
                }
            }
            CopyFilePath | CopyRelativePath => {
                let path = self
                    .active_doc()
                    .and_then(|d| d.path().map(Path::to_path_buf));
                let Some(path) = path else {
                    self.toast(tr("Save the file first to copy its path."));
                    return;
                };
                let shown = match (&self.project, cmd == CopyRelativePath) {
                    (Some(p), true) => path.strip_prefix(&p.root).unwrap_or(&path).to_path_buf(),
                    _ => path,
                };
                ctx.copy_text(shown.display().to_string());
                self.toast(tr("Path copied."));
            }
            ReopenWithEncoding | SaveWithEncoding => {
                let save = cmd == SaveWithEncoding;
                if self.active_doc().is_some_and(|d| d.path().is_some()) {
                    self.overlay = Overlay::encoding(save);
                } else {
                    self.toast(tr("Save the file first to choose its encoding."));
                }
            }
            ChangeLanguage => {
                if self.active_tab().is_some() {
                    self.overlay = Overlay::language();
                }
            }

            QuickOpen => {
                if self.project.is_some() {
                    self.overlay = Overlay::quick_open();
                } else {
                    self.toast(tr("Open a folder first."));
                }
            }
            NewNodaliaApp => self.overlay = Overlay::NewApp(crate::nodalia_ui::NewApp::new(self)),
            GoToLine => {
                if self.active_tab().is_some() {
                    self.overlay = Overlay::go_to_line();
                }
            }
            GoToSymbol => crate::lsp_ui::ask(self, codigo_engine::QueryKind::Symbols, false),
            GoToDefinition => crate::lsp_ui::ask(self, codigo_engine::QueryKind::Definition, false),
            GoToTypeDefinition => {
                crate::lsp_ui::ask(self, codigo_engine::QueryKind::TypeDefinition, false)
            }
            GoToImplementation => {
                crate::lsp_ui::ask(self, codigo_engine::QueryKind::Implementation, false)
            }
            NextProblem => crate::lsp_ui::go_to_problem(self, true),
            PreviousProblem => crate::lsp_ui::go_to_problem(self, false),
            FindReferences => crate::lsp_ui::ask(self, codigo_engine::QueryKind::References, false),
            RenameSymbol => crate::lsp_ui::open_rename(self),
            EditSnippets => crate::snippets_ui::open_user_file(self),
            FormatDocument => crate::lsp_ui::format_document(self),
            QuickFix => crate::lsp_ui::ask(self, codigo_engine::QueryKind::CodeAction, false),
            ShowHover => crate::lsp_ui::ask(self, codigo_engine::QueryKind::Hover, false),
            ShowSignature => crate::lsp_ui::ask(self, codigo_engine::QueryKind::Signature, false),
            TriggerCompletion => {
                crate::lsp_ui::ask(self, codigo_engine::QueryKind::Completion, false)
            }
            ToggleTerminal => crate::terminal_ui::toggle(self, ctx),
            NewTerminal => crate::terminal_ui::new_shell(self, ctx),
            CloseTerminal => crate::terminal_ui::close_active(self),
            RunProject => crate::terminal_ui::run_task(self, ctx, codigo_engine::TaskKind::Run),
            BuildProject => crate::terminal_ui::run_task(self, ctx, codigo_engine::TaskKind::Build),
            TestProject => crate::terminal_ui::run_task(self, ctx, codigo_engine::TaskKind::Test),
            CheckProject => crate::terminal_ui::run_task(self, ctx, codigo_engine::TaskKind::Check),
            StopRun => crate::terminal_ui::stop(self),
            StartDebugging => crate::debug_ui::start(self),
            StopDebugging => crate::debug_ui::stop(self),
            DebugContinue => self.debug.resume(codigo_dap::Command::Continue),
            DebugStepOver => self.debug.resume(codigo_dap::Command::StepOver),
            DebugStepInto => self.debug.resume(codigo_dap::Command::StepInto),
            DebugStepOut => self.debug.resume(codigo_dap::Command::StepOut),
            ToggleBreakpoint => crate::debug_ui::toggle_at_caret(self),
            EditBreakpoint => crate::debug_ui::edit_at_caret(self),
            ShowDebug => {
                self.sidebar_visible = true;
                self.panel = Panel::Debug;
            }
            GitShow => crate::vcs_ui::show(self),
            GitCommit => crate::vcs_ui::commit(self),
            GitStageAll => crate::vcs_ui::stage_all(self),
            GitPull => crate::vcs_ui::pull(self),
            GitPush => crate::vcs_ui::push(self),
            GitFetch => crate::vcs_ui::fetch(self),
            GitSwitchBranch => crate::vcs_ui::open_branches(self),
            GitMerge => crate::vcs_ui::open_merge(self),
            GitMergeAbort => crate::vcs_ui::merge_abort(self),
            GitStash => crate::vcs_ui::stash(self),
            GitStashPop => crate::vcs_ui::stash_pop(self),
            GitToggleBlame => self.toggle_blame(),
            GitHubShow => crate::github_ui::show(self),
            GitHubSignIn => crate::github_ui::sign_in_device(self),
            GitHubSignInCli => crate::github_ui::sign_in_cli(self),
            GitHubSignOut => crate::github_ui::sign_out(self),
            GitHubRefresh => crate::github_ui::refresh(self),
            CloneRepository => crate::github_ui::open_clone(self),
            GitHubCreatePull => crate::github_ui::open_create_pull(self),
            GitLabShow => crate::gitlab_ui::show(self),
            GitLabSignIn => crate::gitlab_ui::sign_in(self),
            GitLabSignOut => crate::gitlab_ui::sign_out(self),
            GitLabRefresh => crate::gitlab_ui::refresh(self),
            GitLabCreateMergeRequest => crate::gitlab_ui::open_create_merge_request(self),
            GitLabClone => crate::gitlab_ui::open_clone(self),
            AiShow => crate::ai_ui::show(self),
            AiExplain => crate::ai_ui::task(self, codigo_ai::prompts::Task::Explain),
            AiFix => crate::ai_ui::task(self, codigo_ai::prompts::Task::Fix),
            AiRefactor => crate::ai_ui::task(self, codigo_ai::prompts::Task::Refactor),
            AiDocument => crate::ai_ui::task(self, codigo_ai::prompts::Task::Document),
            AiTest => crate::ai_ui::task(self, codigo_ai::prompts::Task::Test),
            AiEdit => crate::ai_ui::open_edit(self),
            AiCommitMessage => crate::ai_ui::commit_message(self),
            AiReviewChanges => crate::ai_ui::review_changes(self),
            AiFixOutput => crate::ai_ui::fix_output(self, true),
            AiSuggest => crate::inline_ui::request(self, ctx, true),
            AiSettings => crate::ai_ui::open_settings(self),
            NextTab => {
                if !self.tabs.is_empty() {
                    self.active = (self.active + 1) % self.tabs.len();
                    self.focus_editor = true;
                    self.session_dirty = true;
                }
            }
            PreviousTab => {
                if !self.tabs.is_empty() {
                    self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
                    self.focus_editor = true;
                    self.session_dirty = true;
                }
            }

            Preferences => {
                self.overlay =
                    Overlay::Preferences(Box::new(crate::prefs_ui::PrefsState::new(self)))
            }
            KeyboardShortcuts => self.overlay = Overlay::Shortcuts(String::new()),
            EditKeybindings => self.edit_keybindings(),
            ImportTheme => crate::dialogs::request(
                self,
                crate::dialogs::Request::new(crate::dialogs::Purpose::ImportTheme),
            ),
            About => self.overlay = Overlay::About,
        }
    }

    /// Grow the selection to the smallest syntax node that contains it, or to the whole line and
    /// then the whole file where the language has no grammar.
    fn expand_selection(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let sel = tab.doc.buffer().primary();
        let (start, end) = (sel.start(), sel.end());
        let rope = tab.doc.buffer().rope().clone();
        tab.doc.ensure_parsed();
        let (sb, eb) = (rope.char_to_byte(start), rope.char_to_byte(end));
        let grown = tab
            .doc
            .syntax_mut()
            .and_then(|s| s.enclosing_range(sb..eb))
            .map(|r| (rope.byte_to_char(r.start), rope.byte_to_char(r.end)));
        let buffer = tab.doc.buffer();
        let next = grown.or_else(|| {
            let line = buffer.line_of(start);
            let (ls, le) = (buffer.line_start(line), buffer.line_end(line));
            if (ls, le) != (start, end) && ls <= start && le >= end {
                Some((ls, le))
            } else {
                let all = (0, buffer.len_chars());
                (all != (start, end)).then_some(all)
            }
        });
        if let Some((a, b)) = next {
            tab.view.expansion.push((start, end));
            tab.doc.navigate(|buf| {
                buf.set_selections(codigo_text::Selections::single(
                    codigo_text::Selection::new(a, b),
                ));
            });
            tab.view.reveal = true;
        }
    }

    /// Undo the last expansion, step by step back to where it began.
    fn shrink_selection(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let now = tab.doc.buffer().primary().range();
        // Only trust the history while the selection is where an expansion left it.
        while let Some((a, b)) = tab.view.expansion.pop() {
            if (a, b) != (now.start, now.end) {
                tab.doc.navigate(|buf| {
                    buf.set_selections(codigo_text::Selections::single(
                        codigo_text::Selection::new(a, b),
                    ));
                });
                tab.view.reveal = true;
                return;
            }
        }
    }

    fn fold_at_caret(&mut self, fold: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.view.folds.sync(tab.doc.buffer());
        let buffer = tab.doc.buffer();
        let line = buffer.line_of(buffer.primary().head);
        if fold {
            if tab.view.folds.fold_at(buffer, line) {
                let header = tab.view.folds.region_at(line).map_or(line, |r| r.start);
                let at = buffer.line_end(header);
                tab.doc.navigate(|b| b.set_cursor(at));
            }
        } else {
            tab.view.folds.unfold_at(line);
        }
    }

    fn fold_all(&mut self, fold: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if fold {
            tab.view.folds.sync(tab.doc.buffer());
            tab.view.folds.fold_all(tab.doc.buffer());
            // Keep the caret on a line that is still showing.
            let buffer = tab.doc.buffer();
            let line = buffer.line_of(buffer.primary().head);
            if let Some((first, _)) = tab.view.folds.hidden_range_of(line) {
                let at = buffer.line_end(first.saturating_sub(1));
                tab.doc.navigate(|b| b.set_cursor(at));
            }
        } else {
            tab.view.folds.unfold_all();
        }
    }

    /// Note a long jump of the caret, once per frame, so Go back can return to where it left.
    fn track_navigation(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let buffer = tab.doc.buffer();
        let now = (tab.doc.id(), buffer.primary().head);
        let nav = &mut self.nav;
        if nav.jumping {
            nav.jumping = false;
            nav.at = Some(now);
            return;
        }
        if let Some(prev) = nav.at {
            let far = if prev.0 == now.0 {
                let a = buffer.line_of(prev.1.min(buffer.len_chars()));
                let b = buffer.line_of(now.1);
                a.abs_diff(b) >= JUMP_LINES
            } else {
                true
            };
            if far {
                nav.back.push(prev);
                if nav.back.len() > NAV_LIMIT {
                    nav.back.remove(0);
                }
                nav.forward.clear();
            }
        }
        nav.at = Some(now);
    }

    fn navigate_history(&mut self, back: bool) {
        let Some(here) = self.nav.at else {
            return;
        };
        // Skip places whose file has been closed.
        let target = loop {
            let next = if back {
                self.nav.back.pop()
            } else {
                self.nav.forward.pop()
            };
            match next {
                Some((id, at)) if self.tabs.iter().any(|t| t.doc.id() == id) => break (id, at),
                Some(_) => continue,
                None => {
                    self.toast(tr(if back {
                        "Nothing to go back to."
                    } else {
                        "Nothing to go forward to."
                    }));
                    return;
                }
            }
        };
        if back {
            self.nav.forward.push(here);
        } else {
            self.nav.back.push(here);
        }
        if let Some(i) = self.tabs.iter().position(|t| t.doc.id() == target.0) {
            self.active = i;
            if let Some(tab) = self.tabs.get_mut(i) {
                tab.doc.navigate(|b| {
                    let at = target.1.min(b.len_chars());
                    b.set_cursor(at);
                });
                tab.view.reveal = true;
            }
            self.focus_editor = true;
        }
        self.nav.jumping = true;
    }

    fn edit(&mut self, f: impl FnOnce(&mut codigo_text::Buffer) -> Vec<codigo_text::Change>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.doc.apply(f);
            tab.view.reveal = true;
            self.last_edit = Some(Instant::now());
        }
    }

    fn select(&mut self, f: impl FnOnce(&mut codigo_text::Buffer)) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.doc.navigate(f);
            tab.view.reveal = true;
        }
    }

    fn zoom(&mut self, delta: f32) {
        self.settings.font_size = (self.settings.font_size + delta).clamp(
            codigo_engine::settings::MIN_FONT_SIZE,
            codigo_engine::settings::MAX_FONT_SIZE,
        );
        self.save_settings();
    }

    pub fn request_quit(&mut self, ctx: &egui::Context) {
        let dirty = self.dirty_tabs();
        if dirty.is_empty() {
            self.save_session();
            self.ignore_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.overlay = Overlay::Confirm(crate::overlays::Confirm::Quit);
        }
    }

    pub fn quit_now(&mut self, ctx: &egui::Context) {
        self.save_session();
        self.ignore_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    // --- Find ----------------------------------------------------------------------------------

    pub fn open_find(&mut self, replace: bool) {
        if self.active_tab().is_none() {
            return;
        }
        self.find.open = true;
        self.find.replace = replace || self.find.replace && self.find.open;
        self.find.focus = true;
        let selected = self
            .active_tab()
            .map(|t| t.doc.buffer().selected_text(false))
            .filter(|s| !s.is_empty() && !s.contains('\n'));
        if let Some(s) = selected {
            self.find.query.pattern = s;
        }
    }

    pub fn close_find(&mut self) {
        self.find.open = false;
        self.focus_editor = true;
    }

    /// Bring the find bar's matcher and counts up to date with its query and the text.
    pub fn refresh_find(&mut self) {
        if !self.find.open {
            self.find.matcher = None;
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let stamp = (
            tab.doc.id(),
            tab.doc.buffer().revision(),
            self.find.query.clone(),
        );
        let sel = tab.doc.buffer().primary();
        if self.find.stamp == stamp && self.find.matcher.is_some() == !stamp.2.pattern.is_empty() {
            // Only the current match can have moved.
            self.find.current = None;
            if let Some(m) = &self.find.matcher {
                let all = m.find_all(tab.doc.buffer().rope(), 100_000);
                self.find.current = all
                    .iter()
                    .position(|f| f.start == sel.start() && f.end == sel.end());
            }
            return;
        }
        match codigo_text::search::Matcher::new(&self.find.query) {
            Ok(m) => {
                let all = m.find_all(tab.doc.buffer().rope(), 100_000);
                self.find.count = all.len();
                self.find.current = all
                    .iter()
                    .position(|f| f.start == sel.start() && f.end == sel.end());
                self.find.error = None;
                self.find.matcher = Some(m);
            }
            Err(e) => {
                self.find.matcher = None;
                self.find.count = 0;
                self.find.current = None;
                self.find.error = (!e.is_empty()).then_some(e);
            }
        }
        self.find.stamp = stamp;
    }

    /// Select the next or previous match, wrapping around.
    pub fn find_step(&mut self, forward: bool) {
        if self.find.query.pattern.is_empty() {
            self.open_find(false);
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Ok(matcher) = codigo_text::search::Matcher::new(&self.find.query) else {
            return;
        };
        let all = matcher.find_all(tab.doc.buffer().rope(), 100_000);
        if all.is_empty() {
            return;
        }
        let sel = tab.doc.buffer().primary();
        let pick = if forward {
            all.iter()
                .find(|m| m.start >= sel.end())
                .or_else(|| all.first())
        } else {
            all.iter()
                .rev()
                .find(|m| m.end <= sel.start())
                .or_else(|| all.last())
        };
        if let Some(m) = pick.copied() {
            tab.doc.navigate(|b| {
                b.set_selections(codigo_text::Selections::single(Selection::new(
                    m.start, m.end,
                )));
            });
            tab.view.reveal = true;
        }
    }

    pub fn replace_current(&mut self) {
        let with = self.find.with.clone();
        let regex = self.find.query.regex;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Ok(matcher) = codigo_text::search::Matcher::new(&self.find.query) else {
            return;
        };
        let sel = tab.doc.buffer().primary();
        let all = matcher.find_all(tab.doc.buffer().rope(), 100_000);
        if let Some(m) = all
            .iter()
            .find(|m| m.start == sel.start() && m.end == sel.end())
            .copied()
        {
            let text = matcher.replacement(tab.doc.buffer().rope(), m, &with, regex);
            tab.doc.apply(|b| {
                b.apply_edits(vec![codigo_text::Edit::new(m.start..m.end, text)])
                    .unwrap_or_default()
            });
        }
        self.find_step(true);
    }

    pub fn replace_all(&mut self) {
        let with = self.find.with.clone();
        let regex = self.find.query.regex;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Ok(matcher) = codigo_text::search::Matcher::new(&self.find.query) else {
            return;
        };
        let all = matcher.find_all(tab.doc.buffer().rope(), 1_000_000);
        if all.is_empty() {
            return;
        }
        let count = all.len();
        let edits = matcher.replace_edits(tab.doc.buffer().rope(), &all, &with, regex);
        tab.doc.apply(|b| b.apply_edits(edits).unwrap_or_default());
        self.toast(trf("Replaced {} matches.", &[&count.to_string()]));
    }

    // --- Frame ---------------------------------------------------------------------------------

    fn shortcuts(&mut self, ctx: &egui::Context, editor_has_focus: bool) {
        if !matches!(self.overlay, Overlay::None) {
            return;
        }
        let text_focus = ctx.egui_wants_keyboard_input() && !editor_has_focus;
        let mut commands: Vec<Cmd> = Vec::new();
        // Most specific first: egui matches a shortcut even when Shift or Alt are also held.
        let mut table: Vec<(Cmd, codigo_engine::Shortcut)> = Cmd::ALL
            .iter()
            .filter_map(|c| c.shortcut().map(|s| (*c, s)))
            .collect();
        table.sort_by_key(|(_, s)| std::cmp::Reverse(u8::from(s.shift) + u8::from(s.alt)));
        ctx.input_mut(|i| {
            for (cmd, s) in &table {
                let text_only = matches!(
                    cmd,
                    Cmd::Undo
                        | Cmd::Redo
                        | Cmd::Cut
                        | Cmd::Copy
                        | Cmd::Paste
                        | Cmd::SelectAll
                        | Cmd::SelectLine
                        | Cmd::Indent
                        | Cmd::Outdent
                        | Cmd::MoveLineUp
                        | Cmd::MoveLineDown
                        | Cmd::OpenLineBelow
                        | Cmd::OpenLineAbove
                        | Cmd::CollapseSelections
                );
                if text_focus && text_only {
                    continue;
                }
                if *cmd == Cmd::CollapseSelections {
                    // Escape closes things first; only collapse when nothing else wants it.
                    continue;
                }
                let mut mods = Modifiers::NONE;
                mods.shift = s.shift;
                mods.alt = s.alt;
                if s.primary {
                    mods.command = true;
                }
                if let Some(key) = to_egui_key(s.key) {
                    if i.consume_key(mods, key) {
                        commands.push(*cmd);
                    }
                }
            }
            // Zoom in is "Ctrl+=" on most keyboards.
            if i.consume_key(Modifiers::COMMAND, Key::Equals) {
                commands.push(Cmd::ZoomIn);
            }
        });
        for cmd in commands {
            self.run(ctx, cmd);
        }
        // Escape: close the find bar, otherwise collapse to one cursor.
        if ctx.input(|i| i.key_pressed(Key::Escape)) && !text_focus {
            if self.find.open {
                self.close_find();
            } else if editor_has_focus {
                self.run(ctx, Cmd::CollapseSelections);
            }
        } else if ctx.input(|i| i.key_pressed(Key::Escape)) && self.find.open {
            self.close_find();
        }
    }

    /// Read a VS Code theme and make its colours the editor's, with the window's appearance
    /// following the theme's.
    pub fn import_theme(&mut self, path: &Path) {
        let text = match std::fs::metadata(path) {
            Ok(m) if m.len() > 4 * 1024 * 1024 => {
                self.toast(tr("The file is too big to be a theme."));
                return;
            }
            Ok(_) => std::fs::read_to_string(path),
            Err(e) => Err(e),
        };
        let imported = match text {
            Ok(text) => codigo_engine::theme::import_vscode(&text),
            Err(e) => Err(e.to_string()),
        };
        match imported {
            Ok(theme) => {
                self.settings.color_overrides = theme.overrides;
                self.settings.appearance = if theme.dark {
                    codigo_engine::Appearance::Dark
                } else {
                    codigo_engine::Appearance::Light
                };
                self.save_settings();
                self.toast(trf("Imported the theme {}.", &[&theme.name]));
            }
            Err(e) => self.toast(trf("That file is not a theme: {}", &[&e])),
        }
    }

    /// Open `keybindings.json`, writing a short explanation into it first when it is new.
    fn edit_keybindings(&mut self) {
        const EXAMPLE: &str = "{\n  \"edit.upperCase\": \"Ctrl+Alt+U\",\n  \"view.foldAll\": \"Ctrl+Alt+Shift+F\",\n  \"file.quit\": \"\"\n}\n";
        let Some(path) = codigo_engine::keymap::file() else {
            self.toast(tr("The settings folder could not be found."));
            return;
        };
        if !path.exists() {
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, EXAMPLE));
            if written.is_err() {
                self.toast(tr("The shortcuts file could not be created."));
                return;
            }
        }
        self.open_path(&path, None, true);
    }

    /// Read `keybindings.json` again when it has changed, and say what is wrong in it.
    fn reload_keymap(&mut self) {
        self.keymap_read = true;
        let stamp = codigo_engine::keymap::file()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        if stamp == self.keymap_stamp {
            return;
        }
        self.keymap_stamp = stamp;
        let map = codigo_engine::keymap::load();
        if let Some(problem) = map.problems.first() {
            self.toast(trf("keybindings.json: {}", &[problem]));
        }
        codigo_engine::keymap::install(map);
    }

    fn external_changes(&mut self) {
        if self.last_disk_check.elapsed() < Duration::from_millis(1500) {
            return;
        }
        self.last_disk_check = Instant::now();
        self.reload_keymap();
        let mut toasts = Vec::new();
        let mut reloaded = None;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if !tab.doc.conflict && tab.doc.changed_on_disk() {
                if tab.doc.is_dirty() {
                    tab.doc.conflict = true;
                } else if tab.doc.reload().is_ok() {
                    reloaded = tab.doc.path().map(Path::to_path_buf);
                    toasts.push(tr("The file changed on disk and was reloaded."));
                }
            }
        }
        if let Some(path) = reloaded {
            self.load_marks(path);
        }
        for t in toasts {
            self.toast(t);
        }
    }

    fn autosave(&mut self, ctx: &egui::Context, focus_lost: bool) {
        match self.settings.auto_save {
            AutoSave::Off => {}
            AutoSave::OnFocusLoss => {
                if focus_lost {
                    let dirty: Vec<usize> = self
                        .dirty_tabs()
                        .into_iter()
                        .filter(|i| self.tabs.get(*i).is_some_and(|t| t.doc.path().is_some()))
                        .collect();
                    for i in dirty {
                        self.save_tab(i);
                    }
                }
            }
            AutoSave::AfterDelay => {
                let delay = Duration::from_millis(self.settings.auto_save_delay_ms);
                if let Some(at) = self.last_edit {
                    if at.elapsed() >= delay {
                        self.last_edit = None;
                        let dirty: Vec<usize> = self
                            .dirty_tabs()
                            .into_iter()
                            .filter(|i| self.tabs.get(*i).is_some_and(|t| t.doc.path().is_some()))
                            .collect();
                        for i in dirty {
                            self.save_tab(i);
                        }
                    } else {
                        ctx.request_repaint_after(delay - at.elapsed());
                    }
                }
            }
        }
    }

    /// Which view of the active file has the keyboard: 1 only in a split of one file with the
    /// right side focused.
    pub fn active_pane(&self) -> u8 {
        match &self.split {
            Some(s) if s.right_focused && s.left == s.right => 1,
            _ => 0,
        }
    }

    pub fn editor_options(&self, palette: &nodalia_theme::Palette) -> editor::Options {
        editor::Options {
            font_size: self.settings.font_size,
            line_height: self.settings.line_height,
            colors: std::sync::Arc::new(crate::syntax_theme::editor_colors(
                &self.settings,
                palette,
            )),
            cursor: self.settings.cursor_style,
            cursor_blink: self.settings.cursor_blink,
            rulers: self.settings.rulers.clone(),
            indent_guides: self.settings.indent_guides,
            word_wrap: self.settings.word_wrap,
            line_numbers: self.settings.line_numbers,
            highlight_line: self.settings.highlight_active_line,
            whitespace: self.settings.show_whitespace,
            minimap: self.settings.minimap,
            blame: self.settings.blame,
            folding: self.settings.code_folding,
            bracket_matching: self.settings.bracket_matching,
            highlight_occurrences: self.settings.highlight_occurrences,
            sticky_scroll: self.settings.sticky_scroll,
            scroll_past_end: self.settings.scroll_past_end,
            wheel_speed: self.settings.wheel_speed,
            auto_close_pairs: self.settings.auto_close_pairs,
        }
    }

    /// Carry out what the editor asked for.
    pub fn editor_output(&mut self, ctx: &egui::Context, out: Output) {
        if let Some(text) = out.copied {
            ctx.copy_text(text);
        }
        if out.edited {
            self.last_edit = Some(Instant::now());
        }
        crate::lsp_ui::update(self, out.edited);
        crate::snippets_ui::update(self);
        crate::inline_ui::update(self, out.edited);
        crate::nextedit_ui::update(self, out.edited);
        if let Some(line) = out.gutter_click {
            if let Some(path) = self
                .tabs
                .get(self.active)
                .and_then(|t| t.doc.path().map(Path::to_path_buf))
            {
                self.debug.toggle(&path, line);
            } else {
                self.toast(tr("Save the file first to set a breakpoint in it."));
            }
        }
        if let Some(line) = out.gutter_edit {
            crate::debug_ui::open_edit(self, line);
        }
        for cmd in out.commands {
            self.run(ctx, cmd);
        }
    }
}

pub(crate) fn to_egui_key(key: codigo_engine::Key) -> Option<Key> {
    use codigo_engine::Key as K;
    Some(match key {
        K::A => Key::A,
        K::B => Key::B,
        K::C => Key::C,
        K::D => Key::D,
        K::E => Key::E,
        K::F => Key::F,
        K::G => Key::G,
        K::H => Key::H,
        K::I => Key::I,
        K::J => Key::J,
        K::K => Key::K,
        K::L => Key::L,
        K::M => Key::M,
        K::N => Key::N,
        K::O => Key::O,
        K::P => Key::P,
        K::Q => Key::Q,
        K::R => Key::R,
        K::S => Key::S,
        K::T => Key::T,
        K::U => Key::U,
        K::V => Key::V,
        K::W => Key::W,
        K::X => Key::X,
        K::Y => Key::Y,
        K::Z => Key::Z,
        K::Num0 => Key::Num0,
        K::Num1 => Key::Num1,
        K::Num2 => Key::Num2,
        K::Num3 => Key::Num3,
        K::Num4 => Key::Num4,
        K::Num5 => Key::Num5,
        K::Num6 => Key::Num6,
        K::Num7 => Key::Num7,
        K::Num8 => Key::Num8,
        K::Num9 => Key::Num9,
        K::F1 => Key::F1,
        K::F2 => Key::F2,
        K::F3 => Key::F3,
        K::F4 => Key::F4,
        K::F5 => Key::F5,
        K::F6 => Key::F6,
        K::F7 => Key::F7,
        K::F8 => Key::F8,
        K::F9 => Key::F9,
        K::F10 => Key::F10,
        K::F11 => Key::F11,
        K::F12 => Key::F12,
        K::Enter => Key::Enter,
        K::Escape => Key::Escape,
        K::Tab => Key::Tab,
        K::Backspace => Key::Backspace,
        K::Delete => Key::Delete,
        K::Space => Key::Space,
        K::Up => Key::ArrowUp,
        K::Down => Key::ArrowDown,
        K::Left => Key::ArrowLeft,
        K::Right => Key::ArrowRight,
        K::Home => Key::Home,
        K::End => Key::End,
        K::PageUp => Key::PageUp,
        K::PageDown => Key::PageDown,
        K::Plus => Key::Plus,
        K::Minus => Key::Minus,
        K::Comma => Key::Comma,
        K::Period => Key::Period,
        K::Slash => Key::Slash,
        K::Backslash => Key::Backslash,
        K::Backtick => Key::Backtick,
        K::OpenBracket => Key::OpenBracket,
        K::CloseBracket => Key::CloseBracket,
        K::Semicolon => Key::Semicolon,
        K::Quote => Key::Quote,
    })
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(req) = self.pending_pick.take() {
            crate::dialogs::start(self, frame, req);
        }
        self.apply_appearance(&ctx);
        self.apply_fonts_and_scale(&ctx);
        self.updates.tick(&ctx);
        self.poll();
        self.open_from_file_manager(&ctx);
        self.sync_language_servers();
        crate::lsp_ui::poll(self);
        crate::ai_ui::poll(self);
        crate::door::poll(self);
        self.external_changes();

        let decorated = !self.ndl_controls();
        if self.decorated != Some(decorated) {
            if self.decorated.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(decorated));
            }
            self.decorated = Some(decorated);
        }

        // Closing the window asks about unsaved work first.
        if ctx.input(|i| i.viewport().close_requested()) && !self.ignore_close {
            if !self.dirty_tabs().is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.overlay = Overlay::Confirm(crate::overlays::Confirm::Quit);
            } else {
                self.save_session();
            }
        }

        let pane = self.active_pane();
        let editor_focus = self
            .tabs
            .get(self.active)
            .is_some_and(|t| ctx.memory(|m| m.has_focus(editor::editor_id(t.doc.id().0, pane))));
        crate::file_ui::keys(self, &ctx);
        crate::lsp_ui::keys(self, &ctx);
        crate::inline_ui::keys(self, &ctx, editor_focus);
        crate::nextedit_ui::keys(self, &ctx, editor_focus);
        crate::inline_ui::poll(self, &ctx);
        crate::nextedit_ui::poll(self, &ctx);
        crate::snippets_ui::keys(self, &ctx, editor_focus);
        crate::terminal_ui::input(self, &ctx);
        crate::drop_files::handle(self, &ctx);
        self.shortcuts(&ctx, editor_focus);
        if !self.keymap_read {
            self.reload_keymap();
        }
        self.refresh_find();

        ui::show(ui, self);
        self.track_navigation();

        #[cfg(target_os = "linux")]
        if let Some(menu) = &self.menu {
            let chosen = menu.take();
            for id in chosen {
                if id == crate::menu::UPDATES {
                    self.updates.start(true);
                } else if let Some(cmd) = Cmd::from_id(&id) {
                    self.run(&ctx, cmd);
                }
            }
        }

        let focus_lost = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, Event::WindowFocused(false)))
        });
        self.autosave(&ctx, focus_lost);
        let idle = self.dirty_tabs().is_empty();
        self.updates.show(&ctx, idle);

        let now = ctx.input(|i| i.time);
        self.toasts.retain(|t| t.until > now);
        if self.session_dirty && self.last_session.elapsed() > Duration::from_secs(2) {
            self.save_session();
        }
        ctx.request_repaint_after(Duration::from_millis(1500));
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.window_fill.to_normalized_gamma_f32()
    }
}

/// A command works on what is open, so Home gives way to it. The ones about the window don't, nor
/// the ones that ask what to open first: Home leaves when that opens.
fn keeps_home(cmd: Cmd) -> bool {
    use Cmd::*;
    matches!(
        cmd,
        CommandPalette
            | Preferences
            | KeyboardShortcuts
            | EditKeybindings
            | About
            | OpenFile
            | OpenFolder
            | CloneRepository
            | ZoomIn
            | ZoomOut
            | ZoomReset
            | OpenRecent
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_gives_way_to_commands_about_the_open_files_only() {
        assert!(keeps_home(Cmd::Preferences));
        assert!(keeps_home(Cmd::CommandPalette));
        assert!(!keeps_home(Cmd::NewFile));
        assert!(!keeps_home(Cmd::ToggleTerminal));
        // These ask first, and a cancelled dialog leaves Home as it was.
        assert!(keeps_home(Cmd::OpenFile));
        assert!(keeps_home(Cmd::OpenFolder));
    }

    /// Codigo 0.16.0 hung for 38 s at launch on macOS: a small restored tab lived in iCloud
    /// Drive, and `read` on a dataless file blocks until it is downloaded, on the window thread.
    #[test]
    fn a_dataless_file_is_never_read_on_the_window_thread() {
        assert!(read_in_background(10, SF_DATALESS));
        assert!(read_in_background(0, SF_DATALESS | 0x2));
    }

    #[test]
    fn big_files_go_to_the_background_and_small_local_ones_do_not() {
        assert!(!read_in_background(10, 0));
        assert!(!read_in_background(OPEN_IN_BACKGROUND_BYTES, 0x2));
        assert!(read_in_background(OPEN_IN_BACKGROUND_BYTES + 1, 0));
    }

    #[test]
    fn an_ordinary_local_file_has_no_dataless_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"hi").expect("write");
        let meta = std::fs::metadata(&path).expect("metadata");
        assert!(!read_in_background(meta.len(), file_flags(&meta)));
    }
}
