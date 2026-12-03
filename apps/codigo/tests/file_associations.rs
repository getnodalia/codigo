// SPDX-License-Identifier: MIT OR Apache-2.0
//! Código says the same thing in every installer: it can open source files and folders, as one of
//! the apps offered for them and never as the one taking the default.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

fn packaging(path: &str) -> String {
    let full = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging")
        .join(path);
    std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("{}: {e}", full.display()))
}

#[test]
fn linux_offers_source_files_and_folders() {
    let desktop = packaging("linux/dev.danielmiguelt.Codigo.desktop");
    let line = desktop
        .lines()
        .find_map(|l| l.strip_prefix("MimeType="))
        .expect("MimeType=");
    for mime in [
        "text/plain",
        "text/x-rust",
        "application/json",
        "inode/directory",
    ] {
        assert!(line.split(';').any(|m| m == mime), "{mime}");
    }
    assert!(
        desktop.lines().any(|l| l.starts_with("Exec=codigo %F")),
        "Exec takes the files"
    );
}

#[test]
fn macos_declares_alternate_document_types() {
    let plist = packaging("macos/Info.plist.in");
    assert!(plist.contains("<key>CFBundleDocumentTypes</key>"));
    assert!(plist.contains("<string>public.source-code</string>"));
    assert!(plist.contains("<string>public.folder</string>"));
    assert!(
        !plist.contains("<string>Owner</string>"),
        "Código never takes a default"
    );
}

#[test]
fn windows_offers_source_files_and_folders_without_taking_defaults() {
    let wix = packaging("windows/codigo.wxs");
    for ext in ["txt", "md", "rs", "py", "json", "toml"] {
        assert!(wix.contains(&format!("Name=\".{ext}\"")), ".{ext}");
    }
    assert!(wix.contains("Directory\\shell\\Codigo"));
    assert!(
        !wix.contains("<Extension "),
        "no file type is claimed as Código's own"
    );
}
