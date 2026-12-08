//! Open a web link from an agent's reply in the person's browser.
//!
//! The address comes from agent output, so it is untrusted: only a plain `http(s)` address with a
//! host is accepted, and it is handed to the system opener as one argument, never through a shell.

/// Longest address accepted; longer ones are not links a person meant to click.
const MAX_LEN: usize = 4096;

/// Why an address was not opened.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("only http and https links open")]
    Scheme,
    #[error("the link is not a valid web address")]
    Invalid,
    #[error("could not open the browser: {0}")]
    Open(String),
}

/// The address, if it is one Rook will open: `http://` or `https://`, a host, no spaces or
/// control characters, and not too long.
pub fn checked(url: &str) -> Result<&str, LinkError> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return Err(LinkError::Scheme);
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let bad_char = url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\\');
    if url.len() > MAX_LEN || host.is_empty() || host.starts_with('@') || bad_char {
        return Err(LinkError::Invalid);
    }
    Ok(url)
}

/// The system opener and its arguments for `url` on this platform.
fn opener(url: &str) -> (&'static str, Vec<&str>) {
    if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    }
}

/// Open `url` in the default browser.
pub fn open(url: &str) -> Result<(), LinkError> {
    let url = checked(url)?;
    let (program, args) = opener(url);
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| LinkError::Open(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_addresses_are_accepted() {
        for url in [
            "https://docs.rs/serde",
            "HTTPS://Example.com/a?b=1#c",
            "http://localhost:5173/",
        ] {
            assert_eq!(checked(url), Ok(url));
        }
    }

    #[test]
    fn anything_but_a_web_address_is_refused() {
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:a@b.c",
            "ssh://host",
            "-a Calculator",
            "",
        ] {
            assert_eq!(checked(url), Err(LinkError::Scheme), "{url}");
        }
        for url in [
            "https://",
            "https:///path",
            "https://a.com/x y",
            "https://a.com/\n--args",
            "https://a.com/\"x",
            "https://@evil",
        ] {
            assert_eq!(checked(url), Err(LinkError::Invalid), "{url:?}");
        }
        let long = format!("https://a.com/{}", "x".repeat(MAX_LEN));
        assert_eq!(checked(&long), Err(LinkError::Invalid));
    }

    #[test]
    fn the_address_is_one_argument_to_the_system_opener() {
        let (program, args) = opener("https://a.com");
        assert!(["open", "rundll32", "xdg-open"].contains(&program));
        assert_eq!(args.last(), Some(&"https://a.com"));
    }

    #[test]
    fn a_refused_address_is_never_opened() {
        assert_eq!(open("file:///etc/passwd"), Err(LinkError::Scheme));
    }
}
