// SPDX-License-Identifier: MIT OR Apache-2.0
//! Dropping files and folders on the window: files open in tabs, a folder opens as the project.

use std::path::PathBuf;

use egui::{Align2, CornerRadius, FontId, Id, LayerId, Order, Stroke, StrokeKind};
use nodalia_theme::for_egui::color;

use crate::app::App;
use crate::i18n::tr;

/// What a drop holds, sorted by what each path is.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// The first folder dropped; it becomes the project.
    pub folder: Option<PathBuf>,
    /// Every file dropped, in the order given and without repeats.
    pub files: Vec<PathBuf>,
    /// Paths that are neither a file nor a folder, or that no longer exist.
    pub skipped: usize,
}

impl Dropped {
    pub fn sort(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut out = Self::default();
        for path in paths {
            if path.is_dir() {
                if out.folder.is_none() {
                    out.folder = Some(path);
                } else {
                    out.skipped += 1;
                }
            } else if path.is_file() {
                if out.files.contains(&path) {
                    continue;
                }
                out.files.push(path);
            } else {
                out.skipped += 1;
            }
        }
        out
    }
}

/// Take what was dropped this frame and open it; draw a hint while files are being dragged over.
pub fn handle(app: &mut App, ctx: &egui::Context) {
    let paths: Vec<PathBuf> = ctx.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .map(|f| f.path().to_path_buf())
            .collect()
    });
    if !paths.is_empty() {
        let dropped = Dropped::sort(paths);
        if let Some(folder) = dropped.folder {
            app.open_project(folder, true);
        }
        let last = dropped.files.len().saturating_sub(1);
        for (n, file) in dropped.files.iter().enumerate() {
            app.open_path(file, None, n == last);
        }
        if dropped.skipped > 0 {
            app.toast(tr("Some of what you dropped could not be opened."));
        }
    }
    if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
        hint(app, ctx);
    }
}

fn hint(app: &App, ctx: &egui::Context) {
    let (look, _) = app.look(ctx);
    let p = &look.palette;
    let painter = ctx.layer_painter(LayerId::new(
        Order::Foreground,
        Id::unique("codigo-drop-hint"),
    ));
    let screen = ctx.content_rect();
    let frame = screen.shrink(12.0);
    painter.rect_filled(frame, CornerRadius::same(16), color(p.accent_subtle));
    painter.rect_stroke(
        frame,
        CornerRadius::same(16),
        Stroke::new(2.0, color(p.border_focus)),
        StrokeKind::Inside,
    );
    painter.text(
        frame.center(),
        Align2::CENTER_CENTER,
        tr("Drop to open"),
        FontId::proportional(20.0),
        color(p.accent_text),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_is_sorted_into_one_folder_and_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.rs");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, "fn main() {}").unwrap();
        std::fs::write(&b, "hi").unwrap();
        let sub = dir.path().join("sub");
        let other = dir.path().join("other");
        std::fs::create_dir(&sub).unwrap();
        std::fs::create_dir(&other).unwrap();
        let gone = dir.path().join("gone.rs");

        let d = Dropped::sort([a.clone(), sub.clone(), b.clone(), a.clone(), other, gone]);
        assert_eq!(d.folder, Some(sub));
        assert_eq!(d.files, vec![a, b]);
        assert_eq!(d.skipped, 2, "the second folder and the missing path");
    }

    #[test]
    fn an_empty_drop_is_empty() {
        assert_eq!(Dropped::sort(Vec::new()), Dropped::default());
    }
}
