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

/// Whose key is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// Saved in Código.
    Codigo,
    /// Saved in the assistant of another Nodalia app.
    Suite,
}

/// How the other Nodalia apps name the key of a provider. Only the providers with one address of
/// their own: a key for "any service" says nothing about which service it is for.
fn suite_account(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::Anthropic => Some("claude"),
        Provider::OpenAi => Some("openai"),
        Provider::Ollama | Provider::Custom => None,
    }
}

/// The saved key and whose it is, if there is one and a keyring to ask: Código's own, else the
/// one the person gave another Nodalia app, so it is typed once.
pub fn find(provider: Provider) -> Option<(String, Owner)> {
    let some = |k: std::result::Result<Option<String>, String>| k.ok()?.filter(|k| !k.is_empty());
    some(codigo_secret::read(&account(provider)))
        .map(|k| (k, Owner::Codigo))
        .or_else(|| {
            some(codigo_secret::read_suite(suite_account(provider)?)).map(|k| (k, Owner::Suite))
        })
}

/// The saved key, if there is one ([`find`]).
pub fn load(provider: Provider) -> Option<String> {
    find(provider).map(|(key, _)| key)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_key_that_says_who_it_is_for_is_shared() {
        assert_eq!(suite_account(Provider::Anthropic), Some("claude"));
        assert_eq!(suite_account(Provider::OpenAi), Some("openai"));
        assert_eq!(suite_account(Provider::Custom), None);
        assert_eq!(suite_account(Provider::Ollama), None);
    }
}
