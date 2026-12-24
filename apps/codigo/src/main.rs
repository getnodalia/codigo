// SPDX-License-Identifier: MIT OR Apache-2.0
//! Código's desktop app: native egui, drawn in the Nodalia Design Language.
//!
//! `CODIGO_CONFIG_DIR` keeps settings and the session somewhere else than the platform's
//! config folder, which is how two copies run side by side on one computer.

// A window app on Windows: no console opens beside it.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

mod ai_ui;
mod app;
mod blame_ui;
mod brand;
mod chrome;
mod conflict_ui;
mod debug_ui;
mod desk;
mod dialogs;
mod door;
mod drop_files;
mod editor;
mod explorer;
mod file_icons;
mod file_ui;
mod fonts;
mod github_ui;
mod gitlab_ui;
mod glyphs;
mod home;
mod i18n;
mod icon;
mod inline_ui;
mod layout;
#[cfg(target_os = "linux")]
mod linux_menu;
mod lsp_ui;
mod markdown;
mod menu;
mod nextedit_ui;
mod nodalia_ui;
mod overlays;
mod prefs_art;
mod prefs_ui;
mod problems_ui;
mod quality_ui;
mod setup_ui;
mod snippets_ui;
mod splash;
mod syntax_theme;
mod terminal_ui;
mod ui;
mod updates;
mod vcs_ui;
mod widgets;

use std::process::ExitCode;

fn main() -> ExitCode {
    // An agent's MCP program: only the pipe into the window that is open.
    if nodalia_assistant::live::wanted() {
        return match nodalia_assistant::live::stdio(door::APP, app::NAME) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("codigo: {e}");
                ExitCode::FAILURE
            }
        };
    }
    // From the Finder or a launcher the program has no terminal's PATH: `cargo` and language
    // servers would not be found. Done first, before any thread exists.
    codigo_engine::login_env::adopt();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("codigo {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!(
                    "Usage: codigo [FOLDER|FILE...]\n       codigo --mcp   connects an agent (Claude, another editor) to the open window over MCP\n\nCODIGO_CONFIG_DIR=<folder> keeps settings and the session in <folder>."
                );
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
    }
    // A launch that only names files or folders goes to the Código already running, which opens
    // them; macOS hands Finder's documents over as an Apple event instead of arguments. Copies run
    // side by side with their own `CODIGO_CONFIG_DIR` are apps of their own.
    let opener = match nodalia_open::Config::new("dev.danielmiguelt.Codigo")
        .hand_over(std::env::var_os("CODIGO_CONFIG_DIR").is_none())
        .start(std::env::args_os().skip(1))
    {
        nodalia_open::Launch::Forwarded => return ExitCode::SUCCESS,
        nodalia_open::Launch::Run(opener) => opener,
    };
    let open: Vec<std::path::PathBuf> = opener.initial_files().to_vec();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let settings = codigo_engine::Settings::load();
    let ndl_controls = chrome::draws_frame(settings.native_window_controls);
    let mut viewport = chrome::frame(
        egui::ViewportBuilder::default()
            .with_title(app::NAME)
            .with_app_id("dev.danielmiguelt.Codigo")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0]),
        ndl_controls,
    );
    // The drawing the person chose in Preferences; the official one until they do.
    let icon = nodalia_app_icon::Chooser::load(
        &nodalia_app_icon::apps::CODIGO,
        codigo_engine::paths::config_dir(),
    );
    viewport = viewport.with_icon(icon.window_icon());
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        app::NAME,
        options,
        Box::new(move |cc| {
            if let Err(e) = icon.install(&cc.egui_ctx) {
                tracing::warn!("the app icon was not shown in the system: {e}");
            }
            // Number fields and sliders follow the system's decimal mark.
            cc.egui_ctx
                .options_mut(|o| o.decimal_separator = nodalia_region::system().decimal);
            // The window appears with this first frame, so the app itself is built behind the banner.
            let banner = splash::banner(&cc.egui_ctx, &settings);
            let boot = nodalia_splash::Boot::start(
                &cc.egui_ctx,
                banner,
                |_| (),
                move |ctx, ()| app::App::new(ctx, settings, &open, opener),
            );
            Ok(Box::new(boot) as Box<dyn eframe::App>)
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("codigo: {e}");
            ExitCode::FAILURE
        }
    }
}
