// SPDX-License-Identifier: MIT OR Apache-2.0
//! Analysing a whole folder and summing it up.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::duplication::{self, Source};
use crate::rules::{Finding, Severity};
use crate::{analyze_text_with, nodalia, MAX_FILE_BYTES};

/// Files analysed per project at most.
const MAX_FILES: usize = 20_000;
/// Findings kept at most; the worst come first.
const MAX_FINDINGS: usize = 5_000;
/// Languages where copied blocks mean copied code (data and markup repeat by nature).
const CODE: &[&str] = &[
    "rust",
    "python",
    "javascript",
    "typescript",
    "tsx",
    "c",
    "cpp",
    "go",
    "java",
    "bash",
    "csharp",
    "kotlin",
    "swift",
    "dart",
    "scala",
    "php",
    "ruby",
    "zig",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFinding {
    /// Relative to the analysed folder.
    pub path: PathBuf,
    pub finding: Finding,
}

/// What the quality gate says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Passed,
    /// Nothing critical, but major findings remain.
    Warning,
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Worst first, then by file and line.
    pub findings: Vec<ProjectFinding>,
    pub files: usize,
    pub lines: usize,
    /// More was found than is kept, or the analysis was cancelled.
    pub truncated: bool,
}

impl Report {
    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|f| f.finding.severity == severity)
            .count()
    }

    /// Failed on any blocker or critical finding, warns on major ones.
    pub fn gate(&self) -> Gate {
        if self.count(Severity::Blocker) + self.count(Severity::Critical) > 0 {
            Gate::Failed
        } else if self.count(Severity::Major) > 0 {
            Gate::Warning
        } else {
            Gate::Passed
        }
    }
}

fn skipped(path: &str) -> bool {
    let p = path.replace('\\', "/");
    p.ends_with(".lock")
        || p.ends_with(".min.js")
        || p.ends_with(".min.css")
        || p.ends_with("package-lock.json")
        || p.split('/')
            .any(|c| matches!(c, "node_modules" | "vendor" | "dist" | "target" | "build"))
}

/// How far an analysis has got, for a panel that shows it. Both counts are 0 while the folder is
/// still being listed.
#[derive(Debug, Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

/// A file's analysis: what to keep of it for the project-wide checks.
struct Analysed {
    rel: PathBuf,
    lines: usize,
    findings: Vec<Finding>,
    /// The text and language when copied code is looked for in this one.
    code: Option<(String, &'static codigo_syntax::LanguageDef)>,
}

/// Data files (JSON, CSV, lock files, generated tables) over this size are not source: reading
/// them through every rule costs more than anything they could tell.
const MAX_DATA_BYTES: u64 = 192 * 1024;

/// `SF_DATALESS` from macOS's `<sys/stat.h>`: the contents are in iCloud Drive (or another File
/// Provider), and reading the file first downloads it, which can take minutes or never end.
const SF_DATALESS: u32 = 0x4000_0000;

fn is_remote(meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        std::os::macos::fs::MetadataExt::st_flags(meta) & SF_DATALESS != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (meta, SF_DATALESS);
        false
    }
}

/// Analyse one file, or `None` when it is skipped (remote, binary, too big or a data file) or
/// the analysis itself failed. A bug in a rule costs that file, never the whole run.
fn analyse_file(root: &Path, rel: &Path, is_nodalia: bool) -> Option<Analysed> {
    let name = rel.to_string_lossy().into_owned();
    if skipped(&name) {
        return None;
    }
    let path = root.join(rel);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || is_remote(&meta) {
        return None;
    }
    let text = read_text(&path, meta.len())?;
    let file_name = rel
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let lang = codigo_syntax::detect_with_first_line(&file_name, text.lines().next().unwrap_or(""));
    let is_code = CODE.contains(&lang.id);
    if !is_code && meta.len() > MAX_DATA_BYTES {
        return None;
    }
    let lines = text.lines().count();
    let findings = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        analyze_text_with(lang, &name, &text, is_nodalia)
    }))
    .ok()?;
    Some(Analysed {
        rel: rel.to_path_buf(),
        lines,
        findings,
        code: is_code.then_some((text, lang)),
    })
}

/// Analyse every file under `root` that ignore rules do not hide. Binary and big files are
/// skipped. Stops early, with `truncated` set, when `cancel` is.
pub fn analyze_project(root: &Path, cancel: &AtomicBool) -> Report {
    analyze_project_with(root, cancel, &Progress::default())
}

/// [`analyze_project`], counting the files done in `progress` as it goes. The files are analysed
/// on every core: a folder of thousands of files takes seconds, not minutes.
pub fn analyze_project_with(root: &Path, cancel: &AtomicBool, progress: &Progress) -> Report {
    analyze_scope(root, Path::new(""), cancel, progress)
}

/// The files to analyse: everything under `root` for an empty `scope`, else the one file or the
/// folder `scope` names. Paths are relative to `root`. A scope that climbs out of `root`, or does
/// not exist, selects nothing.
fn scoped_files(root: &Path, scope: &Path, cancel: &AtomicBool) -> Vec<PathBuf> {
    if scope.as_os_str().is_empty() {
        return codigo_workspace::list_files(root, MAX_FILES, cancel);
    }
    if scope
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Vec::new();
    }
    let absolute = root.join(scope);
    match std::fs::symlink_metadata(&absolute) {
        Ok(meta) if meta.is_file() => vec![scope.to_path_buf()],
        Ok(meta) if meta.is_dir() => codigo_workspace::list_files(&absolute, MAX_FILES, cancel)
            .into_iter()
            .map(|file| scope.join(file))
            .collect(),
        _ => Vec::new(),
    }
}

/// [`analyze_project_with`] for one file or folder of the project (`scope`, relative to `root`;
/// empty for all of it). The paths in the report stay relative to `root`, so a finding opens the
/// same way whatever was analysed.
pub fn analyze_scope(
    root: &Path,
    scope: &Path,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Report {
    let mut report = Report::default();
    let is_nodalia = nodalia::detect(root);
    let files = scoped_files(root, scope, cancel);
    progress.total.store(files.len(), Ordering::Relaxed);
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Analysed)>> = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(2, std::num::NonZeroUsize::get)
        .clamp(1, 8);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(rel) = files.get(i) else { break };
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(done) = analyse_file(root, rel, is_nodalia) {
                    results
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((i, done));
                }
                progress.done.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
    if cancel.load(Ordering::Relaxed) {
        report.truncated = true;
    }
    let mut analysed = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    analysed.sort_by_key(|(i, _)| *i);
    let mut loaded: Vec<(PathBuf, String, &'static codigo_syntax::LanguageDef)> = Vec::new();
    for (_, file) in analysed {
        report.files += 1;
        report.lines += file.lines;
        for finding in file.findings {
            report.findings.push(ProjectFinding {
                path: file.rel.clone(),
                finding,
            });
        }
        if let Some((text, lang)) = file.code {
            loaded.push((file.rel, text, lang));
        }
    }
    if is_nodalia && !report.truncated {
        let rust: Vec<(usize, String)> = loaded
            .iter()
            .enumerate()
            .filter(|(_, (_, _, lang))| lang.id == "rust")
            .map(|(i, (p, _, _))| (i, p.to_string_lossy().into_owned()))
            .collect();
        let sources: Vec<nodalia::Source> = rust
            .iter()
            .filter_map(|(i, path)| {
                loaded
                    .get(*i)
                    .map(|(_, text, _)| nodalia::Source { path, text })
            })
            .collect();
        for (k, finding) in nodalia::check(&sources) {
            if let Some((i, _)) = rust.get(k) {
                if let Some((path, _, _)) = loaded.get(*i) {
                    report.findings.push(ProjectFinding {
                        path: path.clone(),
                        finding,
                    });
                }
            }
        }
    }
    if !report.truncated {
        let names: Vec<String> = loaded
            .iter()
            .map(|(p, _, _)| p.to_string_lossy().into_owned())
            .collect();
        let sources: Vec<Source> = loaded
            .iter()
            .zip(&names)
            .map(|((_, text, _), name)| Source { path: name, text })
            .collect();
        for (file, finding) in duplication::find(&sources) {
            if let Some((path, _, _)) = loaded.get(file) {
                report.findings.push(ProjectFinding {
                    path: path.clone(),
                    finding,
                });
            }
        }
    }
    report.findings.sort_by(|a, b| {
        b.finding
            .severity
            .cmp(&a.finding.severity)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.finding.line.cmp(&b.finding.line))
    });
    if report.findings.len() > MAX_FINDINGS {
        report.findings.truncate(MAX_FINDINGS);
        report.truncated = true;
    }
    report
}

fn read_text(path: &Path, len: u64) -> Option<String> {
    use std::io::Read;
    if len > MAX_FILE_BYTES as u64 {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_FILE_BYTES || bytes.iter().take(8192).any(|b| *b == 0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project() -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("tempdir");
        let p = d.path();
        fs::create_dir_all(p.join("src")).expect("src");
        fs::create_dir_all(p.join("target")).expect("target");
        fs::write(p.join(".gitignore"), "target/\n").expect("ignore");
        fs::write(
            p.join("src/a.py"),
            "eval(x)\npassword = \"Zq8f2Lm9Xw4Kp7\"\n",
        )
        .expect("a");
        fs::write(p.join("src/b.py"), "# TODO later\nprint(1)\n").expect("b");
        fs::write(p.join("target/c.py"), "eval(x)\n").expect("c");
        fs::write(p.join("src/bin.dat"), [0u8, 1, 2, 0]).expect("bin");
        d
    }

    #[test]
    fn the_project_is_walked_summed_and_sorted_worst_first() {
        let d = project();
        let report = analyze_project(d.path(), &AtomicBool::new(false));
        assert_eq!(report.files, 3, "a.py, b.py and .gitignore");
        let ids: Vec<_> = report.findings.iter().map(|f| f.finding.rule.id).collect();
        assert_eq!(ids, ["eval", "hardcoded-secret", "todo-comment"]);
        assert!(report
            .findings
            .iter()
            .all(|f| !f.path.starts_with("target")));
        assert_eq!(report.gate(), Gate::Failed);
        assert_eq!(report.count(Severity::Info), 1);
    }

    #[test]
    fn a_clean_project_passes_and_a_cancelled_one_says_so() {
        let d = tempfile::tempdir().expect("tempdir");
        fs::write(d.path().join("a.py"), "print(1)\n").expect("a");
        let report = analyze_project(d.path(), &AtomicBool::new(false));
        assert_eq!(report.gate(), Gate::Passed);
        let cancelled = analyze_project(d.path(), &AtomicBool::new(true));
        assert_eq!(cancelled.files, 0);
    }

    #[test]
    fn copied_code_across_files_is_found() {
        let d = tempfile::tempdir().expect("tempdir");
        let block: String = (0..10)
            .map(|i| format!("    total_{i} = compute({i}) + other_{i}\n"))
            .collect();
        fs::write(d.path().join("a.py"), format!("def a():\n{block}")).expect("a");
        fs::write(d.path().join("b.py"), format!("def b():\n{block}")).expect("b");
        let report = analyze_project(d.path(), &AtomicBool::new(false));
        let dup: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.finding.rule.id == "duplicated-block")
            .collect();
        assert_eq!(dup.len(), 1);
        assert_eq!(dup[0].path, PathBuf::from("b.py"));
    }

    #[test]
    fn a_nodalia_project_gets_nodalia_rules_and_others_do_not() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = d.path();
        fs::create_dir_all(p.join("src")).expect("src");
        fs::write(
            p.join("src/spanish.rs"),
            "// SPDX-License-Identifier: MIT OR Apache-2.0\npub const SPANISH: &[(&str, &str)] = &[(\"Open\", \"Abrir\")];\n",
        )
        .expect("table");
        fs::write(
            p.join("src/app.rs"),
            "fn f(ui: &mut Ui) {\n    ui.label(tr(\"Close\"));\n    let c = Color32::from_rgb(1, 2, 3);\n}\n",
        )
        .expect("app");
        let plain = analyze_project(p, &AtomicBool::new(false));
        assert!(plain
            .findings
            .iter()
            .all(|f| !f.finding.rule.id.starts_with("ndl-")));
        fs::write(p.join("Cargo.toml"), "[dependencies]\nnodalia-theme = {}\n").expect("toml");
        let report = analyze_project(p, &AtomicBool::new(false));
        let ids: Vec<_> = report.findings.iter().map(|f| f.finding.rule.id).collect();
        for id in [
            "ndl-colour-literal",
            "ndl-missing-spanish",
            "ndl-missing-spdx",
        ] {
            assert!(ids.contains(&id), "{id} in {ids:?}");
        }
    }

    #[test]
    fn progress_counts_every_listed_file_and_big_data_files_are_skipped() {
        let d = project();
        let big = format!("{{\"k\": [{}]}}", "1,".repeat(200_000));
        fs::write(d.path().join("src/big.json"), big).expect("big");
        let progress = Progress::default();
        let report = analyze_project_with(d.path(), &AtomicBool::new(false), &progress);
        let total = progress.total.load(Ordering::Relaxed);
        assert!(total >= 4, "the listing counts the data file too: {total}");
        assert_eq!(progress.done.load(Ordering::Relaxed), total);
        assert_eq!(report.files, 3, "the 400 KB json is not analysed");
    }

    #[test]
    fn many_files_give_the_same_report_on_every_run() {
        let d = tempfile::tempdir().expect("tempdir");
        for i in 0..60 {
            fs::write(d.path().join(format!("f{i}.py")), "eval(x)\n").expect("file");
        }
        let first = analyze_project(d.path(), &AtomicBool::new(false));
        let second = analyze_project(d.path(), &AtomicBool::new(false));
        assert_eq!(first.files, 60);
        assert_eq!(first.findings, second.findings);
    }

    #[test]
    fn a_scope_limits_the_analysis_to_one_file_or_folder_and_cannot_leave_the_project() {
        let d = project();
        let none = AtomicBool::new(false);
        let one = analyze_scope(d.path(), Path::new("src/a.py"), &none, &Progress::default());
        assert_eq!(one.files, 1);
        assert!(one.findings.iter().all(|f| f.path == Path::new("src/a.py")));
        let folder = analyze_scope(d.path(), Path::new("src"), &none, &Progress::default());
        assert_eq!(folder.files, 2);
        assert!(folder.findings.iter().all(|f| f.path.starts_with("src")));
        for escape in ["../x", "/etc", "src/../src", "missing"] {
            let r = analyze_scope(d.path(), Path::new(escape), &none, &Progress::default());
            assert_eq!(r.files, 0, "{escape}");
        }
    }
}
