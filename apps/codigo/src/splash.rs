// SPDX-License-Identifier: MIT OR Apache-2.0
//! The loading banner: Código's icon over a portrait of Jacquard woven from punched cards while the window gets ready.

use crate::i18n::{self, tr, Lang};
use codigo_engine::Settings;
use nodalia_splash::{preference::STAYS, Colors, Splash};
use nodalia_theme::for_egui::color;
use nodalia_theme::Accent;
use std::time::Duration;

const BACKDROP: &[u8] = include_bytes!("../../../assets/splash/codigo.jpg");
/// What the photograph shows, as the banner prints it.
const CREDIT: &str = "Joseph Marie Jacquard, woven in silk, 1839";

/// The banner in the person's theme and language, or `None` when they switched it off.
pub fn banner(ctx: &egui::Context, settings: &Settings) -> Option<Splash> {
    if !settings.loading_banner {
        return None;
    }
    i18n::set(Lang::from_setting(&settings.language));
    let mode = crate::app::mode_for(
        crate::app::is_dark(settings.appearance, ctx),
        settings.high_contrast,
    );
    let p = nodalia_theme::engineering::palette(mode, Accent::Codigo);
    let colors = Colors::new(
        color(p.surface_window),
        color(p.surface_panel),
        color(p.text_primary),
        color(p.text_secondary),
        color(p.accent_default),
        color(p.control_track),
    );
    let mut splash = Splash::new(crate::app::NAME, env!("CARGO_PKG_VERSION"), colors)
        .with_status(tr("Starting…"))
        .with_backdrop_jpeg(BACKDROP)
        .with_credit(CREDIT);
    let folder = Settings::file().and_then(|p| Some(p.parent()?.to_path_buf()));
    let icon = nodalia_app_icon::Chooser::load(&nodalia_app_icon::apps::CODIGO, folder.clone())
        .picture(256);
    splash = splash.with_icon_rgba(icon.rgba, icon.width, icon.height);
    splash = splash.with_home(folder, &["settings.json"], i18n::current().code());
    if STAYS.contains(&settings.banner_stay) && settings.banner_stay > 0 {
        splash = splash.with_min_visible(Duration::from_secs(settings.banner_stay));
    }
    Some(splash)
}
