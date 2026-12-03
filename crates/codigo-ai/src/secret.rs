// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where an API key lives: the system's keyring (Secret Service on Linux, Keychain on macOS,
//! Credential Manager on Windows), and nowhere else. When there is no keyring, the caller keeps
//! the key for the session only; it is never written to a file.

use crate::{Provider, Result};

const SERVICE: &str = "dev.danielmiguelt.Codigo";

/// What the platform keeps secrets with. macOS goes through `nodalia-secrets`, which reads and
/// writes with Apple's own `security` tool so an updated build never triggers the Keychain
/// prompt; the other systems use the system keyring.
#[cfg(target_os = "macos")]
mod backend {
    use super::SERVICE;
    use crate::{Error, Result};

    pub fn read(account: &str) -> Result<Option<String>> {
        nodalia_secrets::get(SERVICE, account).map_err(|e| Error::Keyring(e.to_string()))
    }

    pub fn write(account: &str, secret: &str) -> Result<()> {
        nodalia_secrets::set(SERVICE, account, secret).map_err(|e| Error::Keyring(e.to_string()))
    }

    pub fn remove(account: &str) -> Result<()> {
        nodalia_secrets::delete(SERVICE, account).map_err(|e| Error::Keyring(e.to_string()))
    }
}

#[cfg(not(target_os = "macos"))]
mod backend {
    use super::SERVICE;
    use crate::{Error, Result};

    fn entry(account: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, account).map_err(|e| Error::Keyring(e.to_string()))
    }

    pub fn read(account: &str) -> Result<Option<String>> {
        match entry(account)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Keyring(e.to_string())),
        }
    }

    pub fn write(account: &str, secret: &str) -> Result<()> {
        entry(account)?
            .set_password(secret)
            .map_err(|e| Error::Keyring(e.to_string()))
    }

    pub fn remove(account: &str) -> Result<()> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Keyring(e.to_string())),
        }
    }
}

fn account(provider: Provider) -> String {
    format!("ai-{}", provider.id())
}

/// Keep the key for a provider in the keyring.
pub fn store(provider: Provider, key: &str) -> Result<()> {
    backend::write(&account(provider), key)
}

/// The saved key, if there is one and a keyring to ask.
pub fn load(provider: Provider) -> Option<String> {
    backend::read(&account(provider))
        .ok()?
        .filter(|k| !k.is_empty())
}

/// Forget the saved key.
pub fn delete(provider: Provider) -> Result<()> {
    backend::remove(&account(provider))
}

/// A key as typed or pasted: no spaces or line breaks, which would make a header invalid.
pub fn clean(typed: &str) -> Option<String> {
    let k = typed.trim();
    (!k.is_empty() && !k.contains(char::is_whitespace) && k.len() <= 512).then(|| k.to_owned())
}
