//! Where the device token lives: the operating system's keychain, and nowhere else. It is never
//! written to a file, logged, or returned by an RPC. If the keychain is not available (a headless
//! Linux box without a Secret Service) sync cannot be turned on; there is no plaintext fallback.

use std::sync::Mutex;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum TokenError {
    #[error("the device token is not valid")]
    Invalid,
    /// The keychain could not be used. The message never contains the token.
    #[error("the system keychain is not available: {0}")]
    Unavailable(String),
}

/// Longest token accepted.
pub const MAX_TOKEN_LEN: usize = 512;

/// A device token is printable ASCII without spaces, so it can sit in a JSON string unchanged.
pub fn validate(token: &str) -> Result<(), TokenError> {
    if token.is_empty()
        || token.len() > MAX_TOKEN_LEN
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        Err(TokenError::Invalid)
    } else {
        Ok(())
    }
}

pub trait TokenStore: Send + Sync {
    fn get(&self) -> Result<Option<String>, TokenError>;
    fn set(&self, token: &str) -> Result<(), TokenError>;
    /// Removing a token that is not there is not an error.
    fn delete(&self) -> Result<(), TokenError>;
}

/// The OS keychain (Keychain on macOS, Credential Manager on Windows, Secret Service on Linux).
pub struct Keychain {
    service: String,
    user: String,
}

impl Keychain {
    /// The entry for the daemon whose data lives in `home`. Keying it by home keeps a test or
    /// second daemon from touching the token of the real one.
    pub fn for_home(home: &std::path::Path) -> Self {
        Self {
            service: format!("dev.rook.rookd:{}", home.display()),
            user: "device-token".into(),
        }
    }

    /// A separate entry, for tests that talk to the real keychain.
    pub fn named(service: &str, user: &str) -> Self {
        Self {
            service: service.into(),
            user: user.into(),
        }
    }

    fn entry(&self) -> Result<keyring::Entry, TokenError> {
        keyring::Entry::new(&self.service, &self.user)
            .map_err(|e| TokenError::Unavailable(e.to_string()))
    }
}

impl TokenStore for Keychain {
    fn get(&self) -> Result<Option<String>, TokenError> {
        match self.entry()?.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(TokenError::Unavailable(e.to_string())),
        }
    }

    fn set(&self, token: &str) -> Result<(), TokenError> {
        validate(token)?;
        self.entry()?
            .set_password(token)
            .map_err(|e| TokenError::Unavailable(e.to_string()))
    }

    fn delete(&self) -> Result<(), TokenError> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(TokenError::Unavailable(e.to_string())),
        }
    }
}

/// For tests and for running without a keychain on purpose (never chosen by the daemon).
#[derive(Default)]
pub struct MemoryTokens(Mutex<Option<String>>);

impl TokenStore for MemoryTokens {
    fn get(&self) -> Result<Option<String>, TokenError> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set(&self, token: &str) -> Result<(), TokenError> {
        validate(token)?;
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(token.into());
        Ok(())
    }

    fn delete(&self) -> Result<(), TokenError> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_printable_ascii_of_sane_length() {
        assert!(validate("rkd_abc123-DEF.xyz").is_ok());
        for bad in [
            "",
            "has space",
            "tab\t",
            "new\nline",
            "ünïcode",
            &"x".repeat(MAX_TOKEN_LEN + 1),
        ] {
            assert_eq!(validate(bad), Err(TokenError::Invalid), "{bad:?}");
        }
    }

    #[test]
    fn the_memory_store_sets_gets_and_deletes() {
        let s = MemoryTokens::default();
        assert_eq!(s.get(), Ok(None));
        s.set("rkd_one").unwrap();
        assert_eq!(s.get(), Ok(Some("rkd_one".into())));
        assert_eq!(s.set("bad token"), Err(TokenError::Invalid));
        assert_eq!(
            s.get(),
            Ok(Some("rkd_one".into())),
            "a refused token changes nothing"
        );
        s.delete().unwrap();
        s.delete().unwrap();
        assert_eq!(s.get(), Ok(None));
    }

    #[test]
    fn errors_never_contain_the_token() {
        let text = TokenError::Unavailable("no secret service".into()).to_string();
        assert!(!text.contains("rkd_"));
        assert_eq!(
            TokenError::Invalid.to_string(),
            "the device token is not valid"
        );
    }

    /// Talks to the real OS keychain (may prompt on macOS), so it is opt-in:
    /// `cargo test -p rookd --lib keychain -- --ignored`.
    #[test]
    #[ignore = "uses the real OS keychain"]
    fn the_real_keychain_round_trips() {
        let k = Keychain::named("dev.rook.rookd.test", "device-token-test");
        k.delete().unwrap();
        assert_eq!(k.get().unwrap(), None);
        k.set("rkd_test_token").unwrap();
        assert_eq!(k.get().unwrap().as_deref(), Some("rkd_test_token"));
        k.delete().unwrap();
        assert_eq!(k.get().unwrap(), None);
    }
}
