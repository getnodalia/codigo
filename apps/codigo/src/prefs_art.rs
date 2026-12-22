// SPDX-License-Identifier: MIT OR Apache-2.0
//! The drawings of Código's Preferences: a small editor with the part each setting is about in the
//! accent. They are drawn in code on the shared sheet of 120 by 64 units.

use codigo_engine::settings::{AutoSave, CursorStyle, IndentStyle, NewLines};
use codigo_engine::theme::{Colors, Rgb, Slot};
use codigo_syntax::Scope;
use egui::Color32;
use nodalia_theme::engineering::preferences::pictures::Sheet;

/// Something to show in the editor of the drawing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    LineNumbers,
    ActiveLine,
    Wrap,
    Whitespace,
    Minimap,
    Folding,
    Sticky,
    Brackets,
    Occurrences,
    IndentGuides,
    Blame,
    Trim,
    FinalNewline,
}

#[cfg(test)]
pub const PARTS: [Part; 13] = [
    Part::LineNumbers,
    Part::ActiveLine,
    Part::Wrap,
    Part::Whitespace,
    Part::Minimap,
    Part::Folding,
    Part::Sticky,
    Part::Brackets,
    Part::Occurrences,
    Part::IndentGuides,
    Part::Blame,
    Part::Trim,
    Part::FinalNewline,
];

pub fn c32(c: Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

/// A line of code as a bar centred on `y`.
fn bar(s: &Sheet, x: f32, y: f32, w: f32, ink: Color32) {
    s.rect(x, y - 1.4, w, 2.8, 1.4, ink);
}

/// Where the rows of the drawing are, and the indent and length of the code on each.
const ROWS: [(f32, f32, f32); 5] = [
    (12.0, 0.0, 34.0),
    (22.0, 9.0, 40.0),
    (32.0, 18.0, 28.0),
    (42.0, 9.0, 32.0),
    (52.0, 0.0, 8.0),
];
const CODE: f32 = 28.0;

/// The editor with one of its parts in the accent.
pub fn part(part: Part) -> impl Fn(&Sheet) {
    move |s| {
        let (faint, accent) = (s.faint(), s.accent());
        if part == Part::ActiveLine {
            s.rect(6.0, 27.0, 108.0, 10.0, 2.0, accent.gamma_multiply(0.35));
        }
        for (y, indent, w) in ROWS {
            if part != Part::Sticky || y > 15.0 {
                bar(s, CODE + indent, y, w, faint);
            }
        }
        match part {
            Part::LineNumbers => {
                for (i, (y, _, _)) in ROWS.iter().enumerate() {
                    s.text(16.0, *y, 8.0, &(i + 1).to_string(), accent);
                }
            }
            Part::ActiveLine => bar(s, CODE + 18.0, 32.0, 28.0, s.ink()),
            Part::Wrap => {
                bar(s, CODE + 9.0, 22.0, 74.0, s.ink());
                bar(s, CODE + 18.0, 32.0, 28.0, accent);
                s.path(&[(113.0, 22.0), (113.0, 32.0), (81.0, 32.0)], 1.4, accent);
                s.path(&[(85.0, 29.0), (81.0, 32.0), (85.0, 35.0)], 1.4, accent);
            }
            Part::Whitespace => {
                for (y, indent, _) in ROWS {
                    let mut x = CODE + 1.5;
                    while x < CODE + indent {
                        s.dot(x, y, 1.1, accent);
                        x += 4.5;
                    }
                }
                s.line((CODE + 44.0, 12.0), (CODE + 56.0, 12.0), 1.3, accent);
                s.path(
                    &[(CODE + 53.0, 9.5), (CODE + 56.0, 12.0), (CODE + 53.0, 14.5)],
                    1.3,
                    accent,
                );
            }
            Part::Minimap => {
                s.rect(80.0, 6.0, 20.0, 52.0, 2.0, s.soft());
                s.rect(80.0, 6.0, 20.0, 18.0, 2.0, accent.gamma_multiply(0.35));
                for i in 0..9_u8 {
                    let i = f32::from(i);
                    let w = [10.0, 13.0, 8.0][(i as usize) % 3];
                    s.rect(83.0, 10.0 + i * 5.0, w, 1.4, 0.7, accent);
                }
            }
            Part::Folding => {
                for (y, open) in [(12.0, true), (22.0, false)] {
                    let points = if open {
                        [(15.0, y - 1.5), (18.0, y + 1.5), (21.0, y - 1.5)]
                    } else {
                        [(16.5, y - 3.0), (19.5, y), (16.5, y + 3.0)]
                    };
                    s.path(&points, 1.6, accent);
                }
                s.rect(
                    CODE + 53.0,
                    18.5,
                    12.0,
                    7.0,
                    2.0,
                    accent.gamma_multiply(0.35),
                );
                for x in [56.0, 59.0, 62.0] {
                    s.dot(CODE + x, 22.0, 0.9, accent);
                }
            }
            Part::Sticky => {
                s.rect(6.0, 6.0, 108.0, 11.0, 2.0, accent.gamma_multiply(0.35));
                bar(s, CODE, 11.5, 34.0, accent);
            }
            Part::Brackets => {
                s.rect(
                    CODE + 38.0,
                    6.5,
                    8.0,
                    11.0,
                    2.0,
                    accent.gamma_multiply(0.35),
                );
                s.code(CODE + 39.5, 12.0, 9.0, "{", accent);
                s.rect(
                    CODE - 1.5,
                    46.5,
                    11.0,
                    11.0,
                    2.0,
                    accent.gamma_multiply(0.35),
                );
                s.code(CODE + 1.5, 52.0, 9.0, "}", accent);
            }
            Part::Occurrences => {
                for (x, y) in [(9.0, 22.0), (31.0, 32.0), (18.0, 42.0)] {
                    s.rect(
                        CODE + x,
                        y - 4.0,
                        17.0,
                        8.0,
                        2.0,
                        accent.gamma_multiply(0.35),
                    );
                    bar(s, CODE + x + 2.0, y, 13.0, accent);
                }
            }
            Part::IndentGuides => {
                s.line((CODE + 2.0, 17.0), (CODE + 2.0, 47.0), 1.2, accent);
                s.line((CODE + 11.0, 27.0), (CODE + 11.0, 37.0), 1.2, accent);
            }
            Part::Blame => {
                s.dot(84.0, 32.0, 3.0, accent);
                bar(s, 90.0, 32.0, 20.0, accent);
            }
            Part::Trim => {
                for (x, y) in [(38.0, 12.0), (52.0, 22.0), (49.0, 32.0)] {
                    let x = CODE + x;
                    s.rect(x, y - 4.0, 18.0, 8.0, 2.0, accent.gamma_multiply(0.25));
                    for i in [4.0, 9.0, 14.0] {
                        s.dot(x + i, y, 1.1, accent);
                    }
                    s.line((x, y), (x + 18.0, y), 1.2, accent);
                }
            }
            Part::FinalNewline => {
                s.path(&[(58.0, 47.0), (58.0, 52.0), (42.0, 52.0)], 1.6, accent);
                s.path(&[(46.0, 48.5), (42.0, 52.0), (46.0, 55.5)], 1.6, accent);
            }
        }
    }
}

/// A theme's own colours: its background, a few words of code and the current line.
pub fn theme(colors: Colors) -> impl Fn(&Sheet) {
    move |s| {
        let at = |slot| c32(colors.get(slot));
        s.rect(0.0, 0.0, 120.0, 64.0, 4.0, at(Slot::Background));
        s.rect(0.0, 26.0, 120.0, 12.0, 0.0, at(Slot::ActiveLine));
        for (i, (y, _, _)) in ROWS.iter().enumerate() {
            s.text(9.0, *y, 6.0, &(i + 1).to_string(), at(Slot::LineNumbers));
        }
        let words = [
            (12.0, 18.0, 12.0, Scope::Keyword),
            (12.0, 33.0, 24.0, Scope::Function),
            (22.0, 26.0, 11.0, Scope::Keyword),
            (22.0, 40.0, 16.0, Scope::Type),
            (22.0, 59.0, 9.0, Scope::Number),
            (32.0, 26.0, 18.0, Scope::Function),
            (32.0, 47.0, 34.0, Scope::String),
            (42.0, 26.0, 46.0, Scope::Comment),
        ];
        for (y, x, w, scope) in words {
            bar(s, x, y, w, c32(colors.scope(scope)));
        }
        s.rect(83.0, 27.5, 1.6, 9.0, 0.8, at(Slot::Cursor));
        bar(s, 18.0, 52.0, 6.0, at(Slot::Text));
    }
}

pub fn cursor(style: CursorStyle) -> impl Fn(&Sheet) {
    move |s| {
        s.code(28.0, 32.0, 26.0, "ab", s.ink());
        match style {
            CursorStyle::Line => s.rect(62.0, 16.0, 3.0, 32.0, 1.0, s.accent()),
            CursorStyle::Block => s.rect(62.0, 16.0, 16.0, 32.0, 1.0, s.accent()),
            CursorStyle::Underline => s.rect(62.0, 45.0, 16.0, 3.5, 1.0, s.accent()),
        }
    }
}

pub fn indent(style: IndentStyle) -> impl Fn(&Sheet) {
    move |s| {
        for (y, level) in [(16.0, 0.0_f32), (32.0, 1.0), (48.0, 2.0)] {
            let x = 20.0 + level * 22.0;
            bar(s, x, y, 38.0, s.faint());
            for step in 0..level as u8 {
                let from = 20.0 + f32::from(step) * 22.0;
                match style {
                    IndentStyle::Spaces => {
                        for i in [3.0, 8.0, 13.0, 18.0] {
                            s.dot(from + i, y, 1.4, s.accent());
                        }
                    }
                    IndentStyle::Tabs => {
                        s.line((from + 1.0, y), (from + 18.0, y), 1.6, s.accent());
                        let head = [
                            (from + 14.0, y - 3.5),
                            (from + 18.0, y),
                            (from + 14.0, y + 3.5),
                        ];
                        s.path(&head, 1.6, s.accent());
                    }
                    IndentStyle::Language => {
                        s.rect(from + 1.0, y - 3.0, 18.0, 6.0, 2.0, s.accent());
                    }
                }
            }
        }
    }
}

pub fn new_lines(kind: NewLines) -> impl Fn(&Sheet) {
    move |s| {
        let marks: &[&str] = match kind {
            NewLines::Lf => &["LF"],
            NewLines::Crlf => &["CR", "LF"],
        };
        for y in [18.0, 32.0, 46.0] {
            bar(s, 16.0, y, 40.0, s.faint());
            for (i, mark) in marks.iter().enumerate() {
                let x = 61.0 + i as f32 * 19.0;
                s.rect(x, y - 5.0, 17.0, 10.0, 2.5, s.accent().gamma_multiply(0.3));
                s.text(x + 8.5, y, 7.0, mark, s.accent());
            }
        }
    }
}

/// A page of code with the dot of an unsaved file, a second window over it, or a clock.
pub fn auto_save(mode: AutoSave) -> impl Fn(&Sheet) {
    move |s| {
        s.rect(26.0, 8.0, 54.0, 48.0, 4.0, s.soft());
        for (y, w) in [(26.0, 36.0), (35.0, 28.0), (44.0, 33.0)] {
            bar(s, 34.0, y, w, s.faint());
        }
        match mode {
            AutoSave::Off => s.dot(36.0, 16.0, 2.8, s.ink()),
            AutoSave::OnFocusLoss => {
                s.rect(58.0, 24.0, 40.0, 32.0, 4.0, s.accent());
                bar(s, 64.0, 32.0, 16.0, s.soft());
                bar(s, 64.0, 41.0, 26.0, s.soft());
            }
            AutoSave::AfterDelay => {
                s.dot(82.0, 42.0, 14.0, s.accent());
                s.path(&[(82.0, 33.0), (82.0, 42.0), (88.0, 45.0)], 2.2, s.soft());
            }
        }
    }
}

/// The file tree with a hidden file, or one Git ignores, in the accent.
pub fn tree(ignored: bool) -> impl Fn(&Sheet) {
    move |s| {
        for (y, x, w) in [(12.0, 24.0, 38.0), (22.0, 34.0, 44.0), (52.0, 24.0, 34.0)] {
            s.rect(x, y - 3.0, 6.0, 6.0, 1.5, s.faint());
            bar(s, x + 10.0, y, w, s.faint());
        }
        let name = if ignored { "target/" } else { ".env" };
        s.rect(20.0, 28.5, 80.0, 15.0, 3.0, s.accent().gamma_multiply(0.25));
        s.rect(34.0, 33.0, 6.0, 6.0, 1.5, s.accent());
        s.code(45.0, 36.0, 10.0, name, s.accent());
    }
}

/// What the window opens on: Home, or the tabs of the last session.
pub fn start(home: bool) -> impl Fn(&Sheet) {
    move |s| {
        s.rect(14.0, 7.0, 92.0, 50.0, 5.0, s.soft());
        if home {
            s.rect(18.0, 11.0, 20.0, 42.0, 3.0, s.faint());
            for x in [43.0, 63.5, 84.0] {
                s.rect(x, 18.0, 17.0, 14.0, 2.5, s.accent());
                bar(s, x, 37.5, 12.0, s.faint());
            }
        } else {
            s.rect(18.0, 11.0, 26.0, 8.0, 2.5, s.accent());
            s.rect(47.0, 11.0, 26.0, 8.0, 2.5, s.faint());
            for (y, x, w) in [(27.0, 22.0, 40.0), (36.0, 30.0, 46.0), (45.0, 30.0, 30.0)] {
                bar(s, x, y, w, s.faint());
            }
        }
    }
}

/// What happens while typing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Help {
    Pairs,
    Suggest,
    Enter,
}

pub fn typing(help: Help) -> impl Fn(&Sheet) {
    move |s| match help {
        Help::Pairs => {
            s.code(28.0, 32.0, 26.0, "(", s.ink());
            s.rect(47.0, 18.0, 2.4, 28.0, 1.0, s.ink());
            s.code(54.0, 32.0, 26.0, ")", s.accent());
        }
        Help::Suggest | Help::Enter => {
            bar(s, 18.0, 13.0, 22.0, s.ink());
            s.rect(42.0, 8.0, 1.8, 10.0, 0.9, s.ink());
            s.rect(38.0, 22.0, 64.0, 36.0, 3.5, s.soft());
            s.rect(41.0, 25.0, 58.0, 9.0, 2.0, s.accent());
            bar(s, 45.0, 29.5, 30.0, s.soft());
            bar(s, 45.0, 40.0, 38.0, s.faint());
            bar(s, 45.0, 50.0, 26.0, s.faint());
            if help == Help::Enter {
                s.path(&[(93.0, 26.5), (93.0, 30.0), (83.0, 30.0)], 1.5, s.soft());
                s.path(&[(85.5, 27.8), (83.0, 30.0), (85.5, 32.2)], 1.5, s.soft());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodalia_theme::engineering::{self as eng, Look};
    use nodalia_theme::{Accent, Mode};

    fn shapes(picture: &dyn Fn(&Sheet)) -> usize {
        let ctx = egui::Context::default();
        eng::install_fonts(&ctx);
        let look = Look::new(eng::palette(Mode::Dark, Accent::Codigo));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let size = nodalia_theme::engineering::preferences::pictures::SHEET;
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            picture(&Sheet::new(ui.painter(), rect, &look));
        });
        out.textures_delta.clear();
        out.shapes.len()
    }

    #[test]
    fn every_drawing_draws_something() {
        for p in PARTS {
            assert!(shapes(&part(p)) > ROWS.len(), "{p:?} adds nothing");
        }
        for ignored in [false, true] {
            assert!(shapes(&tree(ignored)) > 0);
            assert!(shapes(&start(ignored)) > 0);
        }
        for style in [
            CursorStyle::Line,
            CursorStyle::Block,
            CursorStyle::Underline,
        ] {
            assert!(shapes(&cursor(style)) > 1);
        }
        for style in [
            IndentStyle::Language,
            IndentStyle::Spaces,
            IndentStyle::Tabs,
        ] {
            assert!(shapes(&indent(style)) > 3);
        }
        for mode in [AutoSave::Off, AutoSave::OnFocusLoss, AutoSave::AfterDelay] {
            assert!(shapes(&auto_save(mode)) > 4);
        }
        assert!(shapes(&new_lines(NewLines::Crlf)) > shapes(&new_lines(NewLines::Lf)));
        assert!(shapes(&typing(Help::Enter)) > shapes(&typing(Help::Suggest)));
        assert!(shapes(&typing(Help::Pairs)) > 1);
        for preset in codigo_engine::theme::PRESETS {
            assert!(shapes(&theme(preset.colors())) > 8, "{}", preset.id);
        }
    }
}
