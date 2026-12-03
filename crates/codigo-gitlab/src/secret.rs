// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where the token lives: the system's keyring (Secret Service on Linux, Keychain on macOS,
//! Credential Manager on Windows), one entry per GitLab host, and nowhere else. When there is no
//! keyring, the caller keeps the token for the session only; it is never written to a file.

use crate::{Error, Result};

fn account(host: &str) -> String {
    format!("gitlab:{host}")
}

/// Keep the token for `host` in the keyring.
pub fn store(host: &str, token: &str) -> Result<()> {
    codigo_secret::write(&account(host), token).map_err(Error::Keyring)
}

/// The saved token for `host`, if there is one and a keyring to ask.
pub fn load(host: &str) -> Option<String> {
    codigo_secret::read(&account(host))
        .ok()?
        .filter(|t| !t.is_empty())
}

/// Forget the saved token for `host`.
pub fn delete(host: &str) -> Result<()> {
    codigo_secret::remove(&account(host)).map_err(Error::Keyring)
}
