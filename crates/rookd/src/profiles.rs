//! Isolated agent profiles (R14): agents must not pick up the user's global MCP servers, hooks
//! or settings (the Phase 0 spikes saw agents writing into the user's memory store). Instead they
//! get the MCP servers Rook chooses (R11/R12): `rook-context` for code navigation, and Context7
//! for projects that opted in.
//!
//! Isolation uses each CLI's own flags and never moves or copies credentials:
//! - Claude Code: `--strict-mcp-config --mcp-config '<inline JSON with Rook's servers>'`,
//!   `--allowedTools mcp__<server>` for those servers, and `--setting-sources project,local` (no
//!   user-level settings or hooks).
//! - Codex: `codex exec --ignore-user-config` (skips `$CODEX_HOME/config.toml`, where MCP servers
//!   live; auth is unchanged) plus `-c mcp_servers.<name>.…` for Rook's servers. Interactive
//!   `codex` has no such flag, so it is reported as not isolated and gets no servers.
//! - ACP agents get the servers in `session/new` (see `rook_adapters::acp`); they are not
//!   isolated yet.
//! - Other CLIs: not isolated yet; the session reports `isolated: false`.

use std::path::{Path, PathBuf};

use rook_adapters::mcp::{McpServer, claude_config, codex_overrides, valid_name};

/// The code-nav server Rook gives every isolated agent.
pub const CONTEXT_SERVER: &str = "rook-context";
/// Library docs, for opted-in projects only.
pub const CONTEXT7_SERVER: &str = "context7";
pub const CONTEXT7_URL: &str = "https://mcp.context7.com/mcp";

#[derive(Debug, PartialEq, Eq)]
pub struct Isolation {
    pub argv: Vec<String>,
    pub isolated: bool,
}

/// What an isolated agent runs with.
#[derive(Debug, Default, Clone)]
pub struct Profiles {
    /// The `rookd` binary that serves `context-mcp`; without it agents get no code-nav server.
    context_exe: Option<PathBuf>,
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter()
        .any(|a| a == flag || a.starts_with(&format!("{flag}=")))
}

impl Profiles {
    /// Profiles whose agents get `rook-context` served by `exe context-mcp`.
    pub fn with_context_server(exe: impl Into<PathBuf>) -> Self {
        Self {
            context_exe: Some(exe.into()),
        }
    }

    /// The server that carries Claude Code's permission prompts to the daemon at `socket`
    /// (`rookd permission-mcp`), for one session. `None` without the `rookd` binary.
    pub fn permission_server(
        &self,
        socket: &Path,
        session: &str,
        secret: &str,
    ) -> Option<McpServer> {
        let exe = self.context_exe.as_ref()?;
        Some(McpServer::stdio(
            rook_adapters::claude::PERMISSION_SERVER,
            &exe.display().to_string(),
            &[
                "permission-mcp",
                "--socket",
                &socket.display().to_string(),
                "--session",
                session,
                "--secret",
                secret,
            ],
        ))
    }

    /// The MCP servers for an agent working in `cwd`.
    pub fn servers(&self, cwd: &Path, context7: bool) -> Vec<McpServer> {
        let mut servers = Vec::new();
        if let Some(exe) = &self.context_exe {
            let root = cwd.display().to_string();
            servers.push(McpServer::stdio(
                CONTEXT_SERVER,
                &exe.display().to_string(),
                &["context-mcp", "--root", &root],
            ));
        }
        if context7 {
            servers.push(McpServer::http(CONTEXT7_SERVER, CONTEXT7_URL));
        }
        servers
    }

    /// Rewrite `argv` so the agent runs isolated with `servers`, when Rook knows how for that CLI.
    pub fn isolate(&self, argv: &[String], servers: &[McpServer]) -> Isolation {
        let unchanged = || Isolation {
            argv: argv.to_vec(),
            isolated: false,
        };
        let Some((program, rest)) = argv.split_first() else {
            return unchanged();
        };
        let name = Path::new(program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match name {
            "claude" => {
                // `--mcp-config` and `--allowedTools` take several values, so the boolean
                // `--strict-mcp-config` goes right after them to end the list (a prompt after
                // them would otherwise be read as one more value).
                let mut out = vec![
                    program.clone(),
                    "--mcp-config".into(),
                    claude_config(servers),
                ];
                // Rook's servers are read-only (rook-context) or opted in (Context7): `-p` runs
                // may call them without a permission prompt nobody could answer.
                let allowed: Vec<String> = servers
                    .iter()
                    .filter(|s| valid_name(&s.name))
                    .map(|s| format!("mcp__{}", s.name))
                    .collect();
                if !allowed.is_empty() {
                    out.extend(["--allowedTools".into(), allowed.join(",")]);
                }
                out.push("--strict-mcp-config".into());
                if !has(rest, "--setting-sources") {
                    out.extend(["--setting-sources".into(), "project,local".into()]);
                }
                out.extend(rest.iter().filter(|a| *a != "--strict-mcp-config").cloned());
                Isolation {
                    argv: out,
                    isolated: true,
                }
            }
            "codex" => match rest.iter().position(|a| a == "exec") {
                // Only the first non-flag argument is the subcommand.
                Some(i) if rest[..i].iter().all(|a| a.starts_with('-')) => {
                    let mut out = vec![program.clone()];
                    out.extend(rest[..=i].iter().cloned());
                    if !has(rest, "--ignore-user-config") {
                        out.push("--ignore-user-config".into());
                    }
                    out.extend(codex_overrides(servers));
                    out.extend(rest[i + 1..].iter().cloned());
                    Isolation {
                        argv: out,
                        isolated: true,
                    }
                }
                _ => unchanged(),
            },
            _ => unchanged(),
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
    fn claude_gets_a_strict_inline_mcp_config_and_no_user_settings() {
        let iso = Profiles::default().isolate(&v("claude -p hi --output-format stream-json"), &[]);
        assert!(iso.isolated);
        assert_eq!(
            iso.argv,
            vec![
                "claude".to_string(),
                "--mcp-config".into(),
                r#"{"mcpServers":{}}"#.into(),
                "--strict-mcp-config".into(),
                "--setting-sources".into(),
                "project,local".into(),
                "-p".into(),
                "hi".into(),
                "--output-format".into(),
                "stream-json".into(),
            ]
        );
    }

    #[test]
    fn claude_and_codex_get_rooks_servers() {
        let p = Profiles::with_context_server("/opt/rook/rookd");
        let servers = p.servers(Path::new("/work/app"), true);
        let claude = p.isolate(&v("claude -p hi"), &servers);
        assert_eq!(claude.argv[1], "--mcp-config");
        assert_eq!(
            claude.argv[3..6],
            [
                "--allowedTools",
                "mcp__rook-context,mcp__context7",
                "--strict-mcp-config"
            ]
        );
        let cfg: serde_json::Value = serde_json::from_str(&claude.argv[2]).unwrap();
        assert_eq!(
            cfg["mcpServers"][CONTEXT_SERVER],
            serde_json::json!({"type": "stdio", "command": "/opt/rook/rookd", "args": ["context-mcp", "--root", "/work/app"]})
        );
        assert_eq!(cfg["mcpServers"][CONTEXT7_SERVER]["url"], CONTEXT7_URL);

        let codex = p.isolate(&v("codex exec --json fix-it"), &servers);
        assert_eq!(
            codex.argv,
            [
                "codex",
                "exec",
                "--ignore-user-config",
                "-c",
                r#"mcp_servers.rook-context.command="/opt/rook/rookd""#,
                "-c",
                r#"mcp_servers.rook-context.args=["context-mcp","--root","/work/app"]"#,
                "-c",
                r#"mcp_servers.context7.url="https://mcp.context7.com/mcp""#,
                "--json",
                "fix-it",
            ]
        );
    }

    #[test]
    fn servers_follow_the_context_server_and_the_context7_opt_in() {
        let cwd = Path::new("/w");
        assert!(Profiles::default().servers(cwd, false).is_empty());
        let names = |s: Vec<McpServer>| s.into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(
            names(Profiles::default().servers(cwd, true)),
            [CONTEXT7_SERVER]
        );
        let p = Profiles::with_context_server("/bin/rookd");
        assert_eq!(names(p.servers(cwd, false)), [CONTEXT_SERVER]);
        assert_eq!(
            names(p.servers(cwd, true)),
            [CONTEXT_SERVER, CONTEXT7_SERVER]
        );
    }

    #[test]
    fn existing_flags_are_not_duplicated_and_paths_work() {
        let iso = Profiles::default().isolate(
            &v("/usr/local/bin/claude --strict-mcp-config --setting-sources=project"),
            &[],
        );
        assert_eq!(
            iso.argv
                .iter()
                .filter(|a| *a == "--strict-mcp-config")
                .count(),
            1
        );
        assert!(!iso.argv.contains(&"project,local".to_string()));
        assert!(iso.isolated);
        // A positional prompt never follows a flag that takes several values.
        let positional = Profiles::with_context_server("/bin/rookd").isolate(
            &v("claude --strict-mcp-config --setting-sources project fix-it"),
            &Profiles::with_context_server("/bin/rookd").servers(Path::new("/w"), false),
        );
        let i = positional.argv.iter().position(|a| a == "fix-it").unwrap();
        assert_ne!(positional.argv[i - 1], "--allowedTools");
        assert_eq!(positional.argv[i - 2], "--setting-sources");
    }

    #[test]
    fn codex_exec_ignores_the_user_config() {
        let p = Profiles::default();
        let iso = p.isolate(&v("codex exec --json fix-it"), &[]);
        assert_eq!(iso.argv, v("codex exec --ignore-user-config --json fix-it"));
        assert!(iso.isolated);
        let flags_first = p.isolate(&v("codex --oss exec x"), &[]);
        assert_eq!(
            flags_first.argv,
            v("codex --oss exec --ignore-user-config x")
        );
    }

    #[test]
    fn interactive_codex_and_other_clis_are_reported_not_isolated() {
        let p = Profiles::with_context_server("/bin/rookd");
        let servers = p.servers(Path::new("/w"), true);
        for argv in ["codex", "codex resume exec", "agent -p x", "sh -c true"] {
            let iso = p.isolate(&v(argv), &servers);
            assert_eq!(
                iso,
                Isolation {
                    argv: v(argv),
                    isolated: false
                },
                "{argv}"
            );
        }
        assert!(!p.isolate(&[], &servers).isolated);
    }
}
