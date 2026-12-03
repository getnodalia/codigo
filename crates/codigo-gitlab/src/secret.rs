// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where the token lives: the system's keyring (Secret Service on Linux, Keychain on macOS,
//! Credential Manager on Windows), one entry per GitLab host, and nowhere else. When there is no
//! keyring, the caller keeps the token for the session only; it is never written to a file.

use crate::Result;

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

fn account(host: &str) -> String {
    format!("gitlab:{host}")
}

/// Keep the token for `host` in the keyring.
pub fn store(host: &str, token: &str) -> Result<()> {
    backend::write(&account(host), token)
}

/// The saved token for `host`, if there is one and a keyring to ask.
pub fn load(host: &str) -> Option<String> {
    backend::read(&account(host))
        .ok()?
        .filter(|t| !t.is_empty())
}

/// Forget the saved token for `host`.
pub fn delete(host: &str) -> Result<()> {
    backend::remove(&account(host))
}
