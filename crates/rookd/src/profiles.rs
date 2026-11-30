//! Isolated agent profiles (R14): agents must not pick up the user's global MCP servers, hooks
//! or settings (the Phase 0 spikes saw agents writing into the user's memory store).
//!
//! Isolation uses each CLI's own flags and never moves or copies credentials:
//! - Claude Code: `--strict-mcp-config --mcp-config <profile>/mcp.json` (no servers) and
//!   `--setting-sources project,local` (no user-level settings or hooks).
//! - Codex: `codex exec --ignore-user-config` (skips `$CODEX_HOME/config.toml`, where MCP servers
//!   live; auth is unchanged). Interactive `codex` has no such flag, so it is reported as not
//!   isolated.
//! - Other CLIs: not isolated yet; the session reports `isolated: false`.

use std::path::{Path, PathBuf};

pub const EMPTY_MCP: &str = "{\"mcpServers\":{}}\n";

#[derive(Debug, PartialEq, Eq)]
pub struct Isolation {
    pub argv: Vec<String>,
    pub isolated: bool,
}

pub struct Profiles {
    root: PathBuf,
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter()
        .any(|a| a == flag || a.starts_with(&format!("{flag}=")))
}

impl Profiles {
    /// Profiles live under `root` (`$ROOK_HOME/profiles`).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn dir(&self, agent: &str) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let dir = self.root.join(agent);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        Ok(dir)
    }

    /// Rewrite `argv` so the agent runs isolated, when Rook knows how for that CLI.
    pub fn isolate(&self, argv: &[String]) -> std::io::Result<Isolation> {
        let unchanged = || Isolation {
            argv: argv.to_vec(),
            isolated: false,
        };
        let Some((program, rest)) = argv.split_first() else {
            return Ok(unchanged());
        };
        let name = Path::new(program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match name {
            "claude" => {
                let mcp = self.dir("claude")?.join("mcp.json");
                if std::fs::read_to_string(&mcp).ok().as_deref() != Some(EMPTY_MCP) {
                    std::fs::write(&mcp, EMPTY_MCP)?;
                }
                let mut out = vec![program.clone()];
                if !has(rest, "--strict-mcp-config") {
                    out.push("--strict-mcp-config".into());
                }
                // Our empty config comes first; explicit --mcp-config files in `rest` still load.
                out.extend(["--mcp-config".into(), mcp.display().to_string()]);
                if !has(rest, "--setting-sources") {
                    out.extend(["--setting-sources".into(), "project,local".into()]);
                }
                out.extend(rest.iter().cloned());
                Ok(Isolation {
                    argv: out,
                    isolated: true,
                })
            }
            "codex" => match rest.iter().position(|a| a == "exec") {
                // Only the first non-flag argument is the subcommand.
                Some(i) if rest[..i].iter().all(|a| a.starts_with('-')) => {
                    let mut out = vec![program.clone()];
                    out.extend(rest[..=i].iter().cloned());
                    if !has(rest, "--ignore-user-config") {
                        out.push("--ignore-user-config".into());
                    }
                    out.extend(rest[i + 1..].iter().cloned());
                    Ok(Isolation {
                        argv: out,
                        isolated: true,
                    })
                }
                _ => Ok(unchanged()),
            },
            _ => Ok(unchanged()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn claude_gets_an_empty_strict_mcp_config_and_no_user_settings() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profiles::new(dir.path().join("profiles"));
        let iso = p
            .isolate(&v("claude -p hi --output-format stream-json"))
            .unwrap();
        let mcp = dir.path().join("profiles/claude/mcp.json");
        assert!(iso.isolated);
        assert_eq!(
            iso.argv,
            vec![
                "claude".to_string(),
                "--strict-mcp-config".into(),
                "--mcp-config".into(),
                mcp.display().to_string(),
                "--setting-sources".into(),
                "project,local".into(),
                "-p".into(),
                "hi".into(),
                "--output-format".into(),
                "stream-json".into(),
            ]
        );
        assert_eq!(std::fs::read_to_string(&mcp).unwrap(), EMPTY_MCP);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(mcp.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn existing_flags_are_not_duplicated_and_paths_work() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profiles::new(dir.path());
        let iso = p
            .isolate(&v(
                "/usr/local/bin/claude --strict-mcp-config --setting-sources=project",
            ))
            .unwrap();
        assert_eq!(
            iso.argv
                .iter()
                .filter(|a| *a == "--strict-mcp-config")
                .count(),
            1
        );
        assert!(!iso.argv.contains(&"project,local".to_string()));
        assert!(iso.isolated);
    }

    #[test]
    fn codex_exec_ignores_the_user_config() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profiles::new(dir.path());
        let iso = p.isolate(&v("codex exec --json fix-it")).unwrap();
        assert_eq!(iso.argv, v("codex exec --ignore-user-config --json fix-it"));
        assert!(iso.isolated);
        let flags_first = p.isolate(&v("codex --oss exec x")).unwrap();
        assert_eq!(
            flags_first.argv,
            v("codex --oss exec --ignore-user-config x")
        );
    }

    #[test]
    fn interactive_codex_and_other_clis_are_reported_not_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let p = Profiles::new(dir.path());
        for argv in ["codex", "codex resume exec", "agent -p x", "sh -c true"] {
            let iso = p.isolate(&v(argv)).unwrap();
            assert_eq!(
                iso,
                Isolation {
                    argv: v(argv),
                    isolated: false
                },
                "{argv}"
            );
        }
        assert!(!p.isolate(&[]).unwrap().isolated);
    }
}
