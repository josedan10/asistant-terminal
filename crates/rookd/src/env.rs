//! Clean child environment (R9): only allowlisted variables are inherited from the daemon, so
//! secrets in the daemon's environment (API keys, tokens) never reach an agent by accident.

use std::collections::BTreeMap;

/// Variables copied from the daemon's environment when present.
pub const INHERIT: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR", "TZ",
];

pub const TERM: &str = "xterm-256color";

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum EnvError {
    #[error("invalid environment variable name {0:?}")]
    BadName(String),
    #[error("environment variable {0} contains a NUL byte")]
    Nul(String),
}

fn valid_name(k: &str) -> bool {
    let mut chars = k.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_uppercase() || c == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Build a child environment: allowlisted parent vars, then fixed Rook vars, then per-session
/// extras (which may override the inherited ones but not `ROOK_SESSION_ID`).
pub fn build<I>(
    parent: I,
    session_id: &str,
    extra: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, EnvError>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut env: BTreeMap<String, String> = parent
        .into_iter()
        .filter(|(k, _)| INHERIT.contains(&k.as_str()))
        .collect();
    env.insert("TERM".into(), TERM.into());
    env.insert("COLORTERM".into(), "truecolor".into());
    for (k, v) in extra {
        if !valid_name(k) {
            return Err(EnvError::BadName(k.clone()));
        }
        if v.contains('\0') {
            return Err(EnvError::Nul(k.clone()));
        }
        env.insert(k.clone(), v.clone());
    }
    env.insert("ROOK_SESSION_ID".into(), session_id.into());
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parent() -> Vec<(String, String)> {
        [
            ("PATH", "/usr/bin"),
            ("HOME", "/home/u"),
            ("OPENAI_API_KEY", "sk-secret"),
            ("AWS_SECRET_ACCESS_KEY", "x"),
            ("TERM", "dumb"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect()
    }

    #[test]
    fn only_allowlisted_vars_are_inherited() {
        let env = build(parent(), "s1", &BTreeMap::new()).unwrap();
        assert_eq!(env["PATH"], "/usr/bin");
        assert_eq!(env["HOME"], "/home/u");
        assert_eq!(env["TERM"], TERM, "TERM is fixed, not inherited");
        assert_eq!(env["ROOK_SESSION_ID"], "s1");
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert!(!env.contains_key("AWS_SECRET_ACCESS_KEY"));
    }

    #[test]
    fn extras_are_added_but_cannot_spoof_the_session_id() {
        let extra = BTreeMap::from([
            ("FOO_1".to_string(), "bar".to_string()),
            ("ROOK_SESSION_ID".to_string(), "evil".to_string()),
        ]);
        let env = build(parent(), "s1", &extra).unwrap();
        assert_eq!(env["FOO_1"], "bar");
        assert_eq!(env["ROOK_SESSION_ID"], "s1");
    }

    #[test]
    fn bad_names_and_nul_values_are_rejected() {
        for bad in ["", "1X", "a", "X-Y", "X=Y"] {
            let extra = BTreeMap::from([(bad.to_string(), "v".to_string())]);
            assert_eq!(
                build(parent(), "s", &extra),
                Err(EnvError::BadName(bad.into()))
            );
        }
        let extra = BTreeMap::from([("X".to_string(), "a\0b".to_string())]);
        assert_eq!(build(parent(), "s", &extra), Err(EnvError::Nul("X".into())));
    }
}
