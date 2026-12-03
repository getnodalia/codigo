// SPDX-License-Identifier: MIT OR Apache-2.0
//! Where Código keeps a secret: the system's keyring (Secret Service on Linux, Credential
//! Manager on Windows) and, on macOS, `nodalia-secrets`, which saves and reads with Apple's own
//! `security` tool so that an update of an ad hoc signed build never makes the Keychain ask for
//! the login password again. Nothing is ever written to a file. Every call can block: call it from
//! a worker thread.

/// The Keychain / keyring service every Código secret lives under.
const SERVICE: &str = "dev.danielmiguelt.Codigo";

#[cfg(target_os = "macos")]
mod backend {
    use super::SERVICE;

    pub fn read(account: &str) -> Result<Option<String>, String> {
        nodalia_secrets::get(SERVICE, account).map_err(|e| e.to_string())
    }

    pub fn write(account: &str, secret: &str) -> Result<(), String> {
        nodalia_secrets::set(SERVICE, account, secret).map_err(|e| e.to_string())
    }

    pub fn remove(account: &str) -> Result<(), String> {
        nodalia_secrets::delete(SERVICE, account).map_err(|e| e.to_string())
    }
}

#[cfg(not(target_os = "macos"))]
mod backend {
    use super::SERVICE;

    fn entry(account: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, account).map_err(|e| e.to_string())
    }

    pub fn read(account: &str) -> Result<Option<String>, String> {
        match entry(account)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn write(account: &str, secret: &str) -> Result<(), String> {
        entry(account)?
            .set_password(secret)
            .map_err(|e| e.to_string())
    }

    pub fn remove(account: &str) -> Result<(), String> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// The secret saved for `account`, or `None` when there is none.
pub fn read(account: &str) -> Result<Option<String>, String> {
    backend::read(account)
}

/// Saves `secret` for `account`, replacing what was there.
pub fn write(account: &str, secret: &str) -> Result<(), String> {
    backend::write(account, secret)
}

/// Forgets the secret of `account`. Nothing saved is not an error.
pub fn remove(account: &str) -> Result<(), String> {
    backend::remove(account)
}
