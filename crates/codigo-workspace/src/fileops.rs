// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the file tree's context menu does to the disk: create, rename, copy, move and delete.
//!
//! Every function takes the paths it works on and reports failure through `io::Error` with a
//! kind the interface can explain: [`io::ErrorKind::InvalidInput`] for a name that cannot be used
//! and [`io::ErrorKind::AlreadyExists`] for one that is taken. Nothing here overwrites a file:
//! a copy or a move into a folder that has the name already picks `name copy`, `name copy 2`…
//! Names, depth and the number of entries copied are bounded, and a copy never follows a symlink.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Longest name a file system takes, in bytes.
const MAX_NAME_BYTES: usize = 255;
/// Folders deeper than this are not copied.
const MAX_COPY_DEPTH: usize = 64;
/// More entries than this are not copied in one go.
const MAX_COPY_ENTRIES: usize = 200_000;

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// A name for one file or folder, trimmed: not empty, not `.` or `..`, no separator, no control
/// character, and short enough.
pub fn check_name(name: &str) -> io::Result<&str> {
    let name = name.trim();
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > MAX_NAME_BYTES
        || name.chars().any(|c| {
            c == '/' || c == '\\' || c.is_control() || (cfg!(windows) && ":*?\"<>|".contains(c))
        });
    if bad {
        Err(invalid())
    } else {
        Ok(name)
    }
}

/// `name` if `dir` has nothing by that name, else `name copy`, `name copy 2`… (before the
/// extension of a file).
pub fn unique_name(dir: &Path, name: &str, is_dir: bool) -> String {
    if !exists(&dir.join(name)) {
        return name.to_owned();
    }
    let (stem, ext) = match Path::new(name).extension().filter(|_| !is_dir) {
        Some(ext) if !name.starts_with('.') || name.matches('.').count() > 1 => {
            let ext = format!(".{}", ext.to_string_lossy());
            (name.strip_suffix(&ext).unwrap_or(name).to_owned(), ext)
        }
        _ => (name.to_owned(), String::new()),
    };
    let first = format!("{stem} copy{ext}");
    if !exists(&dir.join(&first)) {
        return first;
    }
    (2..)
        .map(|n| format!("{stem} copy {n}{ext}"))
        .find(|candidate| !exists(&dir.join(candidate)))
        .unwrap_or(first)
}

/// A new empty file `name` in `parent`. Never replaces an existing one.
pub fn create_file(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(check_name(name)?);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

/// A new empty folder `name` in `parent`. Never reuses an existing one.
pub fn create_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(check_name(name)?);
    fs::create_dir(&path)?;
    Ok(path)
}

/// Give `path` the name `new_name`, in the same folder. A name that is taken is an error, except
/// for a change of letter case only, which a case-insensitive disk sees as the same name.
pub fn rename(path: &Path, new_name: &str) -> io::Result<PathBuf> {
    let new_name = check_name(new_name)?;
    let parent = path.parent().ok_or_else(invalid)?;
    let target = parent.join(new_name);
    let same_name_other_case = path
        .file_name()
        .is_some_and(|old| old.to_string_lossy().to_lowercase() == new_name.to_lowercase());
    if target == path {
        return Ok(target);
    }
    if exists(&target) && !same_name_other_case {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    fs::rename(path, &target)?;
    Ok(target)
}

/// Whether `dir` is `src` or inside it, which a folder cannot be copied or moved into.
fn inside(src: &Path, dir: &Path) -> bool {
    let src = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    dir.starts_with(&src)
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn into_itself() -> io::Error {
    io::Error::other("a folder cannot go into itself")
}

fn copy_tree(src: &Path, dst: &Path, depth: usize, left: &mut usize) -> io::Result<()> {
    *left = left
        .checked_sub(1)
        .ok_or_else(|| io::Error::other("too many files to copy at once"))?;
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        if depth >= MAX_COPY_DEPTH {
            return Err(io::Error::other("folders nested too deep"));
        }
        fs::create_dir(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()), depth + 1, left)?;
        }
        Ok(())
    } else if meta.file_type().is_symlink() {
        copy_link(src, dst)
    } else {
        fs::copy(src, dst).map(|_| ())
    }
}

#[cfg(unix)]
fn copy_link(src: &Path, dst: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(src)?, dst)
}

/// A link is not followed and, where it cannot be recreated, left out.
#[cfg(not(unix))]
fn copy_link(_src: &Path, _dst: &Path) -> io::Result<()> {
    Ok(())
}

/// Copy a file or a folder into `dir`, under a name that is free there. Returns the new path.
pub fn copy_into(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(invalid)?;
    let is_dir = is_real_dir(src);
    if is_dir && inside(src, dir) {
        return Err(into_itself());
    }
    let target = dir.join(unique_name(dir, &name, is_dir));
    let mut left = MAX_COPY_ENTRIES;
    if let Err(e) = copy_tree(src, &target, 0, &mut left) {
        // Do not leave half a copy behind.
        if is_dir {
            let _ = fs::remove_dir_all(&target);
        } else {
            let _ = fs::remove_file(&target);
        }
        return Err(e);
    }
    Ok(target)
}

/// A copy of `src` next to it (`name copy.ext`).
pub fn duplicate(src: &Path) -> io::Result<PathBuf> {
    let parent = src.parent().ok_or_else(invalid)?;
    copy_into(src, parent)
}

/// Move a file or folder into `dir`, under a name that is free there. Moving something to the
/// folder it is in changes nothing. Across disks it is a copy and then a delete.
pub fn move_into(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(invalid)?;
    if src.parent() == Some(dir) {
        return Ok(src.to_path_buf());
    }
    let is_dir = is_real_dir(src);
    if is_dir && inside(src, dir) {
        return Err(into_itself());
    }
    let target = dir.join(unique_name(dir, &name, is_dir));
    match fs::rename(src, &target) {
        Ok(()) => Ok(target),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let copied = copy_into(src, dir)?;
            delete_unchecked(src)?;
            Ok(copied)
        }
        Err(e) => Err(e),
    }
}

fn delete_unchecked(path: &Path) -> io::Result<()> {
    if is_real_dir(path) {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Delete a file or folder for good. Only what is inside `root` can go, never `root` itself, and
/// a symlink is removed, not what it points to.
pub fn delete(path: &Path, root: &Path) -> io::Result<()> {
    if path == root || !path.starts_with(root) {
        return Err(invalid());
    }
    delete_unchecked(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn kind(r: io::Result<impl std::fmt::Debug>) -> io::ErrorKind {
        r.expect_err("an error").kind()
    }

    #[test]
    fn names_that_are_paths_or_nothing_are_refused() {
        for bad in ["", "  ", ".", "..", "a/b", "a\\b", "a\nb", &"x".repeat(256)] {
            assert_eq!(
                kind(check_name(bad)),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
        }
        assert_eq!(check_name("  main.rs ").expect("ok"), "main.rs");
        assert!(check_name("café ☕.md").is_ok());
    }

    #[test]
    fn creating_never_replaces_what_is_there() {
        let d = dir();
        let file = create_file(d.path(), "a.txt").expect("create");
        fs::write(&file, "keep").expect("write");
        assert_eq!(
            kind(create_file(d.path(), "a.txt")),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(&file).expect("read"), "keep");
        create_dir(d.path(), "sub").expect("dir");
        assert_eq!(
            kind(create_dir(d.path(), "sub")),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            kind(create_file(d.path(), "../x")),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn renaming_refuses_a_taken_name_and_allows_a_change_of_case() {
        let d = dir();
        let a = create_file(d.path(), "a.txt").expect("a");
        create_file(d.path(), "b.txt").expect("b");
        assert_eq!(kind(rename(&a, "b.txt")), io::ErrorKind::AlreadyExists);
        assert!(a.exists(), "nothing was lost");
        let c = rename(&a, "c.md").expect("rename");
        assert!(c.exists() && !a.exists());
        let upper = rename(&c, "C.md").expect("case");
        assert_eq!(upper.file_name().and_then(|n| n.to_str()), Some("C.md"));
        assert_eq!(rename(&upper, "C.md").expect("same"), upper);
    }

    #[test]
    fn a_copy_gets_a_free_name_before_the_extension() {
        let d = dir();
        let a = create_file(d.path(), "a.tar.gz").expect("a");
        let hidden = create_file(d.path(), ".env").expect("env");
        let one = duplicate(&a).expect("one");
        let two = duplicate(&a).expect("two");
        assert_eq!(
            one.file_name().and_then(|n| n.to_str()),
            Some("a.tar copy.gz")
        );
        assert_eq!(
            two.file_name().and_then(|n| n.to_str()),
            Some("a.tar copy 2.gz")
        );
        let h = duplicate(&hidden).expect("hidden");
        assert_eq!(h.file_name().and_then(|n| n.to_str()), Some(".env copy"));
        let folder = create_dir(d.path(), "my.folder").expect("folder");
        let f = duplicate(&folder).expect("folder copy");
        assert_eq!(
            f.file_name().and_then(|n| n.to_str()),
            Some("my.folder copy")
        );
    }

    #[test]
    fn a_folder_is_copied_whole_and_never_into_itself() {
        let d = dir();
        let src = create_dir(d.path(), "src").expect("src");
        fs::create_dir(src.join("deep")).expect("deep");
        fs::write(src.join("deep/x.rs"), "fn x() {}").expect("x");
        let other = create_dir(d.path(), "other").expect("other");
        let copy = copy_into(&src, &other).expect("copy");
        assert_eq!(
            fs::read_to_string(copy.join("deep/x.rs")).expect("read"),
            "fn x() {}"
        );
        assert!(src.join("deep/x.rs").exists(), "the original stays");
        assert!(copy_into(&src, &src).is_err());
        assert!(copy_into(&src, &src.join("deep")).is_err());
        assert!(!src.join("src").exists() && !src.join("deep/src").exists());
    }

    #[test]
    fn moving_keeps_the_content_and_picks_a_free_name() {
        let d = dir();
        let a = create_file(d.path(), "a.txt").expect("a");
        fs::write(&a, "one").expect("write");
        let sub = create_dir(d.path(), "sub").expect("sub");
        fs::write(sub.join("a.txt"), "taken").expect("taken");
        let moved = move_into(&a, &sub).expect("move");
        assert_eq!(
            moved.file_name().and_then(|n| n.to_str()),
            Some("a copy.txt")
        );
        assert_eq!(fs::read_to_string(&moved).expect("read"), "one");
        assert_eq!(
            fs::read_to_string(sub.join("a.txt")).expect("read"),
            "taken"
        );
        assert!(!a.exists());
        assert_eq!(move_into(&moved, &sub).expect("same folder"), moved);
        assert!(move_into(&sub, &sub.join("nested")).is_err());
    }

    #[test]
    fn delete_stays_inside_the_project_and_never_follows_a_link() {
        let d = dir();
        let root = d.path().join("project");
        fs::create_dir(&root).expect("root");
        let outside = d.path().join("outside.txt");
        fs::write(&outside, "safe").expect("outside");
        let tree = create_dir(&root, "tree").expect("tree");
        fs::write(tree.join("f"), "x").expect("f");
        assert_eq!(kind(delete(&root, &root)), io::ErrorKind::InvalidInput);
        assert_eq!(kind(delete(&outside, &root)), io::ErrorKind::InvalidInput);
        delete(&tree, &root).expect("delete folder");
        assert!(!tree.exists());
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(d.path(), &link).expect("link");
            delete(&link, &root).expect("delete link");
            assert!(
                !link.exists() && outside.exists(),
                "the target is untouched"
            );
        }
    }
}
