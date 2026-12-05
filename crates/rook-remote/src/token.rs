//! Where the viewer's access token comes from: a file (which must be private) or the
//! `ROOK_REMOTE_TOKEN` environment variable. Never an argument, and never echoed.

use std::path::Path;

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum TokenError {
    #[error(
        "not signed in: run `rook-remote login` (or set ROOK_REMOTE_TOKEN, or pass --token-file)"
    )]
    Missing,
    #[error("the token is not valid")]
    Invalid,
    #[error("token file: {0}")]
    File(String),
}

const MAX_LEN: usize = 4096;

fn check(raw: &str) -> Result<String, TokenError> {
    let t = raw.trim();
    if t.is_empty() || t.len() > MAX_LEN || !t.bytes().all(|b| b.is_ascii_graphic()) {
        Err(TokenError::Invalid)
    } else {
        Ok(t.to_string())
    }
}

/// A token file that others can read is refused: it is a login.
pub fn from_file(path: &Path) -> Result<String, TokenError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).map_err(|e| TokenError::File(e.kind().to_string()))?;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(TokenError::File(
                "must not be readable by others (chmod 600)".into(),
            ));
        }
    }
    let raw = std::fs::read_to_string(path).map_err(|e| TokenError::File(e.kind().to_string()))?;
    check(&raw)
}

/// `file` wins over the environment value when both are given.
pub fn load(file: Option<&Path>, env_value: Option<&str>) -> Result<String, TokenError> {
    match (file, env_value) {
        (Some(p), _) => from_file(p),
        (None, Some(v)) => check(v),
        (None, None) => Err(TokenError::Missing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, mode: u32, body: &str) -> std::path::PathBuf {
        let p = dir.join("tok");
        std::fs::write(&p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let _ = mode;
        p
    }

    #[test]
    fn reads_a_private_file_and_trims() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), 0o600, "abc.def.ghi\n");
        assert_eq!(load(Some(&p), None).unwrap(), "abc.def.ghi");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_file_others_can_read() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), 0o644, "abc");
        assert!(matches!(from_file(&p), Err(TokenError::File(_))));
    }

    #[test]
    fn file_beats_env_and_nothing_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), 0o600, "from-file");
        assert_eq!(load(Some(&p), Some("from-env")).unwrap(), "from-file");
        assert_eq!(load(None, Some("from-env")).unwrap(), "from-env");
        assert_eq!(load(None, None), Err(TokenError::Missing));
    }

    #[test]
    fn bad_values_are_refused_without_echoing_them() {
        for bad in ["", "   ", "has space", "tab\tin", "ünï"] {
            let e = load(None, Some(bad)).unwrap_err();
            assert_eq!(e, TokenError::Invalid, "{bad:?}");
            assert!(!e.to_string().contains(bad) || bad.is_empty());
        }
        assert_eq!(
            load(None, Some(&"a".repeat(MAX_LEN + 1))),
            Err(TokenError::Invalid)
        );
    }
}
