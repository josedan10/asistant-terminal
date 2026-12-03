//! Relay URLs must use TLS (`wss`); the unencrypted scheme is only for a relay on this machine.
//! The daemon applies the same rule to its own relay setting.

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum UrlError {
    #[error("relay URL must use TLS (wss); the unencrypted scheme is only allowed for localhost")]
    Scheme,
    #[error("relay URL is not valid: {0}")]
    Invalid(&'static str),
}

// reason: accepted for loopback hosts only, enforced in normalize. review-by: 2027-06-01
// nosemgrep: javascript.lang.security.detect-insecure-websocket.detect-insecure-websocket
pub const PLAIN_PREFIX: &str = "ws://";

fn loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Validate a relay URL and return it normalized (`scheme://authority/ws`).
pub fn normalize(input: &str) -> Result<String, UrlError> {
    let input = input.trim();
    if input.len() > 256 || input.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(UrlError::Invalid(
            "whitespace, control characters or too long",
        ));
    }
    let (scheme, rest) = if let Some(r) = input.strip_prefix("wss://") {
        ("wss", r)
    } else if let Some(r) = input.strip_prefix(PLAIN_PREFIX) {
        ("ws", r)
    } else {
        return Err(UrlError::Scheme);
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(UrlError::Invalid("missing host, or credentials in the URL"));
    }
    if !matches!(path, "" | "/" | "/ws") {
        return Err(UrlError::Invalid("path must be empty or /ws"));
    }
    let host = if let Some(end) = authority.strip_prefix('[').and_then(|a| a.find(']')) {
        &authority[..end + 2]
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return Err(UrlError::Invalid("missing host"));
    }
    if let Some(port) = authority
        .rsplit_once(':')
        .map(|(_, p)| p)
        .filter(|_| !authority.ends_with(']'))
        && (port.is_empty() || port.parse::<u16>().is_err())
    {
        return Err(UrlError::Invalid("bad port"));
    }
    if scheme == "ws" && !loopback(host) {
        return Err(UrlError::Scheme);
    }
    Ok(format!("{scheme}://{authority}/ws"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_is_required_off_this_machine() {
        assert_eq!(
            normalize("wss://relay.example.com").unwrap(),
            "wss://relay.example.com/ws"
        );
        assert_eq!(
            normalize(&format!("{PLAIN_PREFIX}relay.example.com/ws")),
            Err(UrlError::Scheme)
        );
        assert_eq!(
            normalize("https://relay.example.com"),
            Err(UrlError::Scheme)
        );
        assert_eq!(
            normalize("ws://127.0.0.1:8080").unwrap(),
            "ws://127.0.0.1:8080/ws"
        );
        assert!(normalize("ws://localhost:1").is_ok());
        assert!(normalize(&format!("{PLAIN_PREFIX}[::1]:9")).is_ok());
    }

    #[test]
    fn odd_urls_are_refused() {
        for bad in [
            "wss://",
            "wss://user:pw@host",
            "wss://host/other",
            "wss://host:99999",
            "wss://host:",
            "wss://ho st",
            "wss://host\n/ws",
        ] {
            assert!(normalize(bad).is_err(), "{bad:?}");
        }
        assert!(normalize(&format!("wss://{}", "a".repeat(300))).is_err());
    }
}
