// SPDX-License-Identifier: MIT OR Apache-2.0
//! An open file: its text, its syntax tree, and what is known about it on disk.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use codigo_syntax::{detect_with_first_line, LanguageDef, Syntax};
use codigo_text::{
    decode, decode_as, decode_with, encode_as, Buffer, Change, Charset, DecodeError, Indent,
    LineEnding,
};
use thiserror::Error;

/// Files bigger than this are refused: an editor is for source, and a rope of a 1 GB log is a
/// way to freeze the window.
pub const MAX_OPEN_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocId(pub u64);

#[derive(Debug, Error)]
pub enum OpenError {
    #[error("could not read the file: {0}")]
    Io(#[from] io::Error),
    #[error("the file is binary")]
    Binary,
    #[error("the file is not UTF-8")]
    NotUtf8,
    #[error("the file is larger than {} MB", MAX_OPEN_BYTES / 1024 / 1024)]
    TooLarge,
}

impl From<DecodeError> for OpenError {
    fn from(e: DecodeError) -> Self {
        match e {
            DecodeError::Binary => OpenError::Binary,
            DecodeError::NotUtf8 => OpenError::NotUtf8,
        }
    }
}

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("this document has no file yet")]
    NoPath,
    #[error("could not write the file: {0}")]
    Io(#[from] io::Error),
    #[error("the encoding cannot write the character {0:?}")]
    Unmappable(char),
}

/// What the file looked like when it was last read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskState {
    modified: Option<SystemTime>,
    len: u64,
}

/// The person's choices for files that say nothing themselves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentPrefs {
    /// Indentation for a file that has none yet; `None` for the language's usual one.
    pub indent: Option<Indent>,
    /// Columns a tab takes; `None` for the language's usual number.
    pub tab_width: Option<usize>,
    /// How the lines of an empty file will end.
    pub new_lines: LineEnding,
}

pub struct Document {
    id: DocId,
    path: Option<PathBuf>,
    buffer: Buffer,
    language: &'static LanguageDef,
    syntax: Option<Syntax>,
    disk: Option<DiskState>,
    prefs: DocumentPrefs,
    /// The file had enough indentation to tell what it uses, so the preferences leave it alone.
    indent_known: bool,
    /// The file changed on disk while this document had unsaved edits, and the user has not
    /// chosen yet.
    pub conflict: bool,
}

impl Document {
    /// A new empty document with no file.
    pub fn untitled(id: DocId) -> Self {
        let mut doc = Self {
            id,
            path: None,
            buffer: Buffer::new(),
            language: codigo_syntax::plain(),
            syntax: None,
            disk: None,
            prefs: DocumentPrefs::default(),
            indent_known: false,
            conflict: false,
        };
        doc.set_language(doc.language);
        doc
    }

    /// Read a file.
    pub fn open(id: DocId, path: &Path) -> Result<Self, OpenError> {
        let meta = fs::metadata(path)?;
        if meta.len() > MAX_OPEN_BYTES {
            return Err(OpenError::TooLarge);
        }
        let bytes = fs::read(path)?;
        let decoded = decode(&bytes)?;
        let first_line = decoded.text.lines().next().unwrap_or("");
        let name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let language = detect_with_first_line(&name, first_line);
        let mut buffer = Buffer::from_decoded(&decoded);
        let own_indent = find_indent(&decoded.text);
        buffer.indent = own_indent.unwrap_or_else(|| default_indent(language));
        buffer.tab_width = language.indent.max(1);
        let mut doc = Self {
            id,
            path: Some(path.to_path_buf()),
            buffer,
            language,
            syntax: None,
            disk: Some(DiskState {
                modified: meta.modified().ok(),
                len: meta.len(),
            }),
            prefs: DocumentPrefs::default(),
            indent_known: own_indent.is_some(),
            conflict: false,
        };
        doc.set_language(language);
        Ok(doc)
    }

    pub fn id(&self) -> DocId {
        self.id
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The file name, or `None` for a document that has no file.
    pub fn file_name(&self) -> Option<String> {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn language(&self) -> &'static LanguageDef {
        self.language
    }

    pub fn is_dirty(&self) -> bool {
        self.buffer.is_dirty()
    }

    /// Choose the language by hand, e.g. from the status bar.
    pub fn set_language(&mut self, language: &'static LanguageDef) {
        self.language = language;
        self.syntax = Syntax::new(language);
        self.fit_tab_width();
    }

    fn fit_tab_width(&mut self) {
        let width = self.prefs.tab_width.unwrap_or(self.language.indent);
        self.buffer.tab_width = width.max(1);
    }

    /// Follow the person's preferences. A file that already has its own indentation or line
    /// endings keeps them.
    pub fn set_prefs(&mut self, prefs: DocumentPrefs) {
        if prefs == self.prefs {
            return;
        }
        if !self.indent_known && prefs.indent != self.prefs.indent {
            self.buffer.indent = prefs
                .indent
                .unwrap_or_else(|| default_indent(self.language));
        }
        if self.buffer.len_chars() == 0 {
            self.buffer.set_line_ending(prefs.new_lines);
        }
        self.prefs = prefs;
        self.fit_tab_width();
    }

    /// Run an edit and keep the syntax tree in step with it. The closure is any `Buffer`
    /// operation that reports its changes: typing, undo, a command.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Buffer) -> (Vec<Change>, R)) -> R {
        let (changes, out) = f(&mut self.buffer);
        self.after_changes(&changes);
        out
    }

    /// Like [`edit`](Document::edit) for operations that only return their changes.
    pub fn apply(&mut self, f: impl FnOnce(&mut Buffer) -> Vec<Change>) {
        self.edit(|b| (f(b), ()));
    }

    /// Run an operation that moves or selects and never edits text: clicks, arrows, selecting.
    /// If it edits anyway, the syntax tree is rebuilt from scratch rather than left wrong.
    pub fn navigate<R>(&mut self, f: impl FnOnce(&mut Buffer) -> R) -> R {
        let revision = self.buffer.revision();
        let out = f(&mut self.buffer);
        if self.buffer.revision() != revision {
            if let Some(s) = self.syntax.as_mut() {
                s.reset();
            }
        }
        out
    }

    fn after_changes(&mut self, changes: &[Change]) {
        if changes.is_empty() {
            return;
        }
        if let Some(s) = self.syntax.as_mut() {
            s.edit(changes);
        }
    }

    /// Bring the syntax tree up to date with the text without waiting: a big text is parsed on a
    /// worker thread. Cheap when nothing changed; the editor calls it before drawing. Returns
    /// true while the colours are still catching up, so the caller should draw again soon.
    pub fn ensure_parsed(&mut self) -> bool {
        match self.syntax.as_mut() {
            Some(s) => s.refresh(self.buffer.rope()),
            None => false,
        }
    }

    /// Parse now and wait for it, for callers that need the finished tree (tests, tools).
    pub fn parse_now(&mut self) {
        if let Some(s) = self.syntax.as_mut() {
            s.reparse(self.buffer.rope());
        }
    }

    pub fn syntax_mut(&mut self) -> Option<&mut Syntax> {
        self.syntax.as_mut()
    }

    // --- Disk -----------------------------------------------------------------------------

    /// Write to the document's own file.
    pub fn save(&mut self) -> Result<(), SaveError> {
        let path = self.path.clone().ok_or(SaveError::NoPath)?;
        self.write_to(&path)
    }

    /// Write to a new file and make it the document's file. The language follows the new name.
    pub fn save_as(&mut self, path: &Path) -> Result<(), SaveError> {
        self.write_to(path)?;
        self.path = Some(path.to_path_buf());
        let name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let first = self.buffer.line_text(0);
        let language = detect_with_first_line(&name, &first);
        if language.id != self.language.id {
            self.set_language(language);
        }
        Ok(())
    }

    /// The file was renamed or moved on disk: follow it, without writing anything. The language
    /// follows the new name, and the unsaved edits stay as they are.
    pub fn moved_to(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
        if let Ok(meta) = fs::metadata(path) {
            self.disk = Some(DiskState {
                modified: meta.modified().ok(),
                len: meta.len(),
            });
        }
        let name = path
            .file_name()
            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
        let first = self.buffer.line_text(0);
        let language = detect_with_first_line(&name, &first);
        if language.id != self.language.id {
            self.set_language(language);
        }
    }

    fn write_to(&mut self, path: &Path) -> Result<(), SaveError> {
        let bytes = encode_as(
            &self.buffer.text(),
            self.buffer.line_ending(),
            self.buffer.bom(),
            self.buffer.charset(),
        )
        .map_err(|e| SaveError::Unmappable(e.0))?;
        write_atomic(path, &bytes)?;
        let meta = fs::metadata(path)?;
        self.disk = Some(DiskState {
            modified: meta.modified().ok(),
            len: meta.len(),
        });
        self.buffer.mark_saved();
        self.conflict = false;
        Ok(())
    }

    /// Read the file again as `charset`, as one undoable edit: for a file whose encoding was
    /// guessed wrong. Unsaved edits are replaced, so the caller asks first.
    pub fn reopen_as(&mut self, charset: Charset) -> Result<(), OpenError> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| OpenError::Io(io::Error::new(io::ErrorKind::NotFound, "no file")))?;
        let meta = fs::metadata(&path)?;
        if meta.len() > MAX_OPEN_BYTES {
            return Err(OpenError::TooLarge);
        }
        let decoded = decode_as(&fs::read(&path)?, charset);
        self.buffer.set_line_ending(decoded.line_ending);
        self.buffer.set_mixed_endings(decoded.mixed_endings);
        self.buffer.set_charset(decoded.charset);
        self.buffer.set_bom(decoded.bom);
        let changes = self.buffer.replace_all_text(&decoded.text);
        self.after_changes(&changes);
        self.buffer.mark_saved();
        self.disk = Some(DiskState {
            modified: meta.modified().ok(),
            len: meta.len(),
        });
        self.conflict = false;
        Ok(())
    }

    /// Write the file in `charset` from now on. Nothing changes when the text has a character
    /// the encoding cannot write. UTF-16 files always carry their byte order mark, since without
    /// it nothing could tell what they are.
    pub fn save_with(&mut self, charset: Charset) -> Result<(), SaveError> {
        let (old_charset, old_bom) = (self.buffer.charset(), self.buffer.bom());
        let utf16 = |c: Charset| c == Charset::UTF16_LE || c == Charset::UTF16_BE;
        self.buffer.set_charset(charset);
        if utf16(charset) {
            self.buffer.set_bom(true);
        } else if utf16(old_charset) {
            self.buffer.set_bom(false);
        }
        let saved = self.save();
        if saved.is_err() {
            self.buffer.set_charset(old_charset);
            self.buffer.set_bom(old_bom);
        }
        saved
    }

    /// True when the file on disk is not the one this document last read or wrote: another
    /// program saved it, or it was deleted.
    pub fn changed_on_disk(&self) -> bool {
        let (Some(path), Some(known)) = (self.path.as_ref(), self.disk) else {
            return false;
        };
        match fs::metadata(path) {
            Ok(m) => m.modified().ok() != known.modified || m.len() != known.len,
            Err(_) => true,
        }
    }

    /// Replace the text with what is on disk, as one undoable edit when the file still exists,
    /// keeping the cursors where they were.
    pub fn reload(&mut self) -> Result<(), OpenError> {
        let path = self
            .path
            .clone()
            .ok_or_else(|| OpenError::Io(io::Error::new(io::ErrorKind::NotFound, "no file")))?;
        let meta = fs::metadata(&path)?;
        if meta.len() > MAX_OPEN_BYTES {
            return Err(OpenError::TooLarge);
        }
        // The code page the file was read as stays when the new bytes are not UTF-8 either.
        let decoded = decode_with(&fs::read(&path)?, Some(self.buffer.charset()))?;
        self.buffer.set_line_ending(decoded.line_ending);
        self.buffer.set_mixed_endings(decoded.mixed_endings);
        self.buffer.set_charset(decoded.charset);
        self.buffer.set_bom(decoded.bom);
        let changes = self.buffer.replace_all_text(&decoded.text);
        self.after_changes(&changes);
        self.buffer.mark_saved();
        self.disk = Some(DiskState {
            modified: meta.modified().ok(),
            len: meta.len(),
        });
        self.conflict = false;
        Ok(())
    }

    /// Remember the file as it is now, so an edit made elsewhere is no longer reported as news
    /// (the user chose to keep their own version).
    pub fn accept_disk_state(&mut self) {
        if let Some(meta) = self.path.as_ref().and_then(|p| fs::metadata(p).ok()) {
            self.disk = Some(DiskState {
                modified: meta.modified().ok(),
                len: meta.len(),
            });
        }
        self.conflict = false;
    }

    /// Strip trailing whitespace from every line and make the text end in one line break, the
    /// usual tidy-on-save. One undoable edit.
    pub fn tidy(&mut self, trim_trailing: bool, final_newline: bool) {
        let text = self.buffer.text();
        let mut out = String::with_capacity(text.len() + 1);
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let (line, cr) = match line.strip_suffix('\r') {
                Some(body) => (body, "\r"),
                None => (line, ""),
            };
            out.push_str(if trim_trailing {
                line.trim_end_matches([' ', '\t'])
            } else {
                line
            });
            out.push_str(cr);
        }
        if final_newline && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        let changes = self.buffer.replace_all_text(&out);
        self.after_changes(&changes);
    }

    pub fn line_ending(&self) -> LineEnding {
        self.buffer.line_ending()
    }
}

/// Write through a temporary file and rename it over the target, so a crash or a full disk
/// leaves the old file whole. Permissions are kept, and a link is written through, not replaced.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = target
        .file_name()
        .map_or(String::from("file"), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.codigo-tmp"));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if let Ok(meta) = fs::metadata(&target) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn default_indent(language: &LanguageDef) -> Indent {
    if language.tabs {
        Indent::Tabs
    } else {
        Indent::Spaces(language.indent.clamp(1, 8))
    }
}

/// The indentation a text already uses: tabs when most indented lines start with one, otherwise
/// the commonest step between a line's indent and the previous indented line's. `default` when
/// the text has too little indentation to tell.
pub fn detect_indent(text: &str, default: Indent) -> Indent {
    find_indent(text).unwrap_or(default)
}

/// The indentation a text already uses, or `None` when it has too little to tell.
fn find_indent(text: &str) -> Option<Indent> {
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut steps = [0usize; 9];
    let mut previous = 0usize;
    for line in text.lines().take(2000) {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let width = line.len() - line.trim_start_matches(' ').len();
        if width > 0 {
            spaces += 1;
            let step = width.abs_diff(previous);
            if let Some(count) = steps.get_mut(step) {
                *count += 1;
            }
        }
        previous = width;
    }
    if tabs + spaces < 3 {
        return None;
    }
    if tabs > spaces {
        return Some(Indent::Tabs);
    }
    let best = steps
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(step, count)| **count > 0 && matches!(step, 2 | 3 | 4 | 8))
        .max_by_key(|(step, count)| (**count, std::cmp::Reverse(*step)));
    best.map(|(step, _)| Indent::Spaces(step))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, bytes).expect("write");
        p
    }

    #[test]
    fn every_extension_and_file_name_a_language_claims_opens_as_that_language() {
        let d = tempfile::tempdir().expect("tempdir");
        let mut seen: Vec<(String, &str)> = Vec::new();
        let mut opened = 0;
        for lang in codigo_syntax::languages() {
            let claims = lang
                .extensions
                .iter()
                .map(|e| format!("sample.{e}"))
                .chain(lang.filenames.iter().map(|f| (*f).to_owned()));
            for name in claims {
                // A name two languages claim can only go to one of them; say which clash.
                if let Some((_, other)) = seen.iter().find(|(n, _)| *n == name) {
                    panic!("{name} is claimed by both {other} and {}", lang.id);
                }
                seen.push((name.clone(), lang.id));
                let p = write(d.path(), &name, b"hello\n");
                let doc = Document::open(DocId(1), &p).unwrap_or_else(|e| panic!("{name}: {e:?}"));
                assert_eq!(doc.language().id, lang.id, "{name}");
                assert_eq!(doc.buffer().text(), "hello\n", "{name}");
                opened += 1;
            }
        }
        assert!(opened > 100, "only {opened} names were checked");
    }

    #[test]
    fn opens_detects_the_language_and_round_trips_crlf_and_bom() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(
            d.path(),
            "a.rs",
            b"\xEF\xBB\xBFfn main() {\r\n    1;\r\n}\r\n",
        );
        let mut doc = Document::open(DocId(1), &p).expect("open");
        assert_eq!(doc.language().id, "rust");
        assert_eq!(doc.line_ending(), LineEnding::CrLf);
        assert!(doc.buffer().bom());
        assert_eq!(doc.buffer().text(), "fn main() {\n    1;\n}\n");
        assert!(!doc.is_dirty());
        doc.apply(|b| b.insert_text("// hi\n"));
        assert!(doc.is_dirty());
        doc.save().expect("save");
        assert!(!doc.is_dirty());
        assert_eq!(
            fs::read(&p).expect("read"),
            b"\xEF\xBB\xBF// hi\r\nfn main() {\r\n    1;\r\n}\r\n"
        );
    }

    #[test]
    fn refuses_binary_missing_and_huge_files() {
        let d = tempfile::tempdir().expect("tempdir");
        let bin = write(d.path(), "b.dat", b"ab\0cd");
        assert!(matches!(
            Document::open(DocId(1), &bin),
            Err(OpenError::Binary)
        ));
        assert!(matches!(
            Document::open(DocId(1), &d.path().join("missing")),
            Err(OpenError::Io(_))
        ));
        assert!(matches!(
            Document::open(DocId(1), d.path()),
            Err(OpenError::Io(_)) | Err(OpenError::NotUtf8) | Err(OpenError::Binary)
        ));
    }

    #[test]
    fn a_latin_file_opens_as_windows_1252_and_saves_in_the_same_bytes() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "l.txt", b"caf\xe9\r\n");
        let mut doc = Document::open(DocId(1), &p).expect("open");
        assert_eq!(doc.buffer().text(), "café\n");
        assert_eq!(doc.buffer().charset(), Charset::WINDOWS_1252);
        doc.apply(|b| b.insert_text("ñ"));
        doc.save().expect("save");
        assert_eq!(fs::read(&p).expect("read"), b"\xf1caf\xe9\r\n");
    }

    #[test]
    fn reopening_as_another_encoding_and_saving_with_one_change_the_file() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "u.txt", "ñandú".as_bytes());
        let mut doc = Document::open(DocId(1), &p).expect("open");
        assert_eq!(doc.buffer().charset(), Charset::UTF8);
        // Wrong on purpose: the bytes read as Windows-1252, then back.
        doc.reopen_as(Charset::WINDOWS_1252).expect("reopen");
        assert_eq!(doc.buffer().text(), "Ã±andÃº");
        assert!(!doc.buffer().is_dirty());
        doc.reopen_as(Charset::UTF8).expect("reopen");
        assert_eq!(doc.buffer().text(), "ñandú");
        // To UTF-16 the file gets its mark; back to UTF-8 the mark goes.
        doc.save_with(Charset::UTF16_LE).expect("save");
        assert_eq!(&fs::read(&p).expect("read")[..2], &[0xFF, 0xFE]);
        assert_eq!(
            Document::open(DocId(2), &p).expect("open").buffer().text(),
            "ñandú"
        );
        doc.save_with(Charset::UTF8).expect("save");
        assert_eq!(fs::read(&p).expect("read"), "ñandú".as_bytes());
    }

    #[test]
    fn saving_with_an_encoding_that_cannot_write_the_text_changes_nothing() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "e.txt", "precio 5€".as_bytes());
        let mut doc = Document::open(DocId(1), &p).expect("open");
        let latin2 = Charset::from_label("ISO-8859-2").expect("label");
        assert!(matches!(
            doc.save_with(latin2),
            Err(SaveError::Unmappable('€'))
        ));
        assert_eq!(doc.buffer().charset(), Charset::UTF8);
        assert_eq!(fs::read(&p).expect("read"), "precio 5€".as_bytes());
    }

    #[test]
    fn untitled_saves_as_and_takes_the_new_language() {
        let d = tempfile::tempdir().expect("tempdir");
        let mut doc = Document::untitled(DocId(2));
        assert!(matches!(doc.save(), Err(SaveError::NoPath)));
        assert_eq!(doc.language().id, "text");
        doc.apply(|b| b.insert_text("def f():\n    pass\n"));
        doc.save_as(&d.path().join("x.py")).expect("save as");
        assert_eq!(doc.language().id, "python");
        assert_eq!(doc.file_name().as_deref(), Some("x.py"));
        assert!(!doc.is_dirty());
        assert!(doc.syntax_mut().is_some());
        doc.ensure_parsed();
        assert!(!doc.syntax_mut().is_some_and(|s| s.is_stale()));
    }

    #[test]
    fn syntax_follows_edits_and_undo() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "a.rs", b"fn a() {}\n");
        let mut doc = Document::open(DocId(1), &p).expect("open");
        doc.ensure_parsed();
        doc.apply(|b| {
            b.set_cursor(0);
            b.insert_text("// c\n")
        });
        assert!(doc.syntax_mut().is_some_and(|s| s.is_stale()));
        doc.ensure_parsed();
        doc.apply(|b| b.undo());
        doc.ensure_parsed();
        assert_eq!(doc.buffer().text(), "fn a() {}\n");
        let n = doc.buffer().line_count();
        let rope = doc.buffer().rope().clone();
        let spans = doc
            .syntax_mut()
            .map(|s| s.spans(&rope, 0..n))
            .unwrap_or_default();
        assert!(spans.iter().any(|l| !l.is_empty()));
    }

    /// A file with both kinds of line ending: only the lines the person touches change.
    #[test]
    fn mixed_line_endings_survive_editing_and_saving() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "a.txt", b"one\r\ntwo \r\nthree\nfour\r\n");
        let mut doc = Document::open(DocId(1), &p).expect("open");
        assert!(doc.buffer().mixed_endings());
        doc.save().expect("save");
        let saved = fs::read(&p).expect("read");
        assert_eq!(saved, b"one\r\ntwo \r\nthree\nfour\r\n");

        // Typing at the end of a line goes before its break, not inside it.
        let end = doc.buffer().line_end(0);
        doc.navigate(|b| b.set_cursor(end));
        doc.apply(|b| b.insert_text("!"));
        doc.tidy(true, true);
        doc.save().expect("save");
        let saved = fs::read(&p).expect("read");
        assert_eq!(saved, b"one!\r\ntwo\r\nthree\nfour\r\n");

        for (ending, expected) in [
            (LineEnding::Lf, &b"one!\ntwo\nthree\nfour\n"[..]),
            (LineEnding::CrLf, b"one!\r\ntwo\r\nthree\r\nfour\r\n"),
        ] {
            let mut doc = Document::open(DocId(1), &p).expect("open");
            assert!(doc.navigate(|b| b.convert_line_ending(ending)));
            assert!(doc.is_dirty() && !doc.buffer().mixed_endings());
            let copy = d.path().join("b.txt");
            doc.save_as(&copy).expect("save");
            assert_eq!(fs::read(&copy).expect("read"), expected);
        }
    }

    #[test]
    fn notices_changes_made_elsewhere_and_reloads_them() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "a.txt", b"one\n");
        let mut doc = Document::open(DocId(1), &p).expect("open");
        assert!(!doc.changed_on_disk());
        fs::write(&p, b"two two\n").expect("external");
        assert!(doc.changed_on_disk());
        doc.reload().expect("reload");
        assert_eq!(doc.buffer().text(), "two two\n");
        assert!(!doc.is_dirty() && !doc.changed_on_disk());
        doc.apply(|b| b.undo());
        assert_eq!(doc.buffer().text(), "one\n");
        fs::remove_file(&p).expect("remove");
        assert!(doc.changed_on_disk());
    }

    #[test]
    fn saving_keeps_permissions_and_leaves_no_temp_file() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write(d.path(), "run.sh", b"#!/bin/sh\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let mut doc = Document::open(DocId(1), &p).expect("open");
        assert_eq!(doc.language().id, "bash");
        doc.apply(|b| b.insert_text("echo hi\n"));
        doc.save().expect("save");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&p).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        let names: Vec<_> = fs::read_dir(d.path())
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["run.sh"]);
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_link_keeps_the_link() {
        let d = tempfile::tempdir().expect("tempdir");
        let real = write(d.path(), "real.txt", b"a\n");
        let link = d.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        let mut doc = Document::open(DocId(1), &link).expect("open");
        doc.apply(|b| b.insert_text("b"));
        doc.save().expect("save");
        assert!(fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&real).expect("read"), "ba\n");
    }

    #[test]
    fn tidy_trims_and_adds_one_final_newline() {
        let mut doc = Document::untitled(DocId(1));
        doc.apply(|b| b.insert_text("a  \n\tb\t\nc"));
        doc.tidy(true, true);
        assert_eq!(doc.buffer().text(), "a\n\tb\nc\n");
        doc.tidy(true, true);
        assert_eq!(doc.buffer().text(), "a\n\tb\nc\n");
        doc.apply(|b| b.undo());
        assert_eq!(doc.buffer().text(), "a  \n\tb\t\nc");
    }

    #[test]
    fn preferences_fill_in_what_a_file_does_not_say() {
        let d = tempfile::tempdir().expect("tempdir");
        let prefs = DocumentPrefs {
            indent: Some(Indent::Tabs),
            tab_width: Some(3),
            new_lines: LineEnding::CrLf,
        };
        let p = write(d.path(), "own.py", b"a:\n  b:\n    c\n  d\n");
        let mut own = Document::open(DocId(1), &p).expect("open");
        own.set_prefs(prefs);
        assert_eq!(own.buffer().indent, Indent::Spaces(2));
        assert_eq!(own.line_ending(), LineEnding::Lf);
        assert_eq!(own.buffer().tab_width, 3);

        let p = write(d.path(), "empty.py", b"");
        let mut empty = Document::open(DocId(2), &p).expect("open");
        empty.set_prefs(prefs);
        assert_eq!(empty.buffer().indent, Indent::Tabs);
        assert_eq!(empty.line_ending(), LineEnding::CrLf);
        assert!(!empty.is_dirty());
        // Another language keeps the chosen width, and the defaults bring the language's back.
        empty.set_language(codigo_syntax::plain());
        assert_eq!(empty.buffer().tab_width, 3);
        empty.set_prefs(DocumentPrefs::default());
        assert_eq!(
            empty.buffer().tab_width,
            codigo_syntax::plain().indent.max(1)
        );
        assert_eq!(empty.line_ending(), LineEnding::Lf);
    }

    #[test]
    fn indentation_is_read_from_the_file() {
        let four = "fn a() {\n    if x {\n        y;\n    }\n}\n";
        assert_eq!(detect_indent(four, Indent::Tabs), Indent::Spaces(4));
        let two = "a:\n  b:\n    c: 1\n  d: 2\n";
        assert_eq!(detect_indent(two, Indent::Spaces(4)), Indent::Spaces(2));
        let tabs = "a {\n\tb;\n\tc {\n\t\td;\n\t}\n}\n";
        assert_eq!(detect_indent(tabs, Indent::Spaces(4)), Indent::Tabs);
        assert_eq!(
            detect_indent("x\ny\n", Indent::Spaces(3)),
            Indent::Spaces(3)
        );
        assert_eq!(detect_indent("", Indent::Tabs), Indent::Tabs);
    }

    #[test]
    fn a_renamed_file_keeps_its_unsaved_edits_and_follows_its_new_name() {
        let d = tempfile::tempdir().expect("tempdir");
        let old = write(d.path(), "a.txt", b"hello\n");
        let mut doc = Document::open(DocId(1), &old).expect("open");
        doc.apply(|b| b.insert_text("x"));
        let new = d.path().join("b.py");
        fs::rename(&old, &new).expect("rename");
        doc.moved_to(&new);
        assert_eq!(doc.path(), Some(new.as_path()));
        assert_eq!(doc.language().id, "python");
        assert!(doc.is_dirty(), "the edits were not saved by the move");
        assert!(doc.buffer().text().starts_with('x'));
        assert!(!doc.conflict);
    }
}
