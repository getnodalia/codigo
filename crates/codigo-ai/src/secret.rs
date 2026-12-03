// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where an API key lives: the system's keyring (Secret Service on Linux, Keychain on macOS,
//! Credential Manager on Windows), and nowhere else. When there is no keyring, the caller keeps
//! the key for the session only; it is never written to a file.

use crate::{Error, Provider, Result};

fn account(provider: Provider) -> String {
    format!("ai-{}", provider.id())
}

/// Keep the key for a provider in the keyring.
pub fn store(provider: Provider, key: &str) -> Result<()> {
    codigo_secret::write(&account(provider), key).map_err(Error::Keyring)
}

/// The saved key, if there is one and a keyring to ask.
pub fn load(provider: Provider) -> Option<String> {
    codigo_secret::read(&account(provider))
        .ok()?
        .filter(|k| !k.is_empty())
}

/// Forget the saved key.
pub fn delete(provider: Provider) -> Result<()> {
    codigo_secret::remove(&account(provider)).map_err(Error::Keyring)
}

/// A key as typed or pasted: no spaces or line breaks, which would make a header invalid.
pub fn clean(typed: &str) -> Option<String> {
    let k = typed.trim();
    (!k.is_empty() && !k.contains(char::is_whitespace) && k.len() <= 512).then(|| k.to_owned())
}
