//! MCP servers Rook hands to agents (Context Broker, R11/R12), rendered in each CLI's own format.
//! Pure: rookd decides which servers a session gets.

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    /// A local process speaking MCP on stdio.
    Stdio { command: String, args: Vec<String> },
    /// A remote server over streamable HTTP.
    Http { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    /// Letters, digits, `-` and `_` only (it becomes a TOML key and part of tool names).
    pub name: String,
    pub transport: Transport,
}

/// Whether `name` is safe as a server name in every agent's config.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl McpServer {
    pub fn stdio(name: &str, command: &str, args: &[&str]) -> Self {
        Self {
            name: name.into(),
            transport: Transport::Stdio {
                command: command.into(),
                args: args.iter().map(|a| (*a).to_string()).collect(),
            },
        }
    }

    pub fn http(name: &str, url: &str) -> Self {
        Self {
            name: name.into(),
            transport: Transport::Http { url: url.into() },
        }
    }
}

fn named(servers: &[McpServer]) -> impl Iterator<Item = &McpServer> {
    servers.iter().filter(|s| valid_name(&s.name))
}

/// The JSON Claude Code takes inline with `--mcp-config`.
pub fn claude_config(servers: &[McpServer]) -> String {
    let map: serde_json::Map<String, Value> = named(servers)
        .map(|s| {
            let v = match &s.transport {
                Transport::Stdio { command, args } => {
                    json!({ "type": "stdio", "command": command, "args": args })
                }
                Transport::Http { url } => json!({ "type": "http", "url": url }),
            };
            (s.name.clone(), v)
        })
        .collect();
    json!({ "mcpServers": map }).to_string()
}

/// `-c key=value` overrides that add the servers to a `codex exec` run. Values are TOML; JSON
/// strings and string arrays are valid TOML.
pub fn codex_overrides(servers: &[McpServer]) -> Vec<String> {
    let mut out = Vec::new();
    for s in named(servers) {
        let key = format!("mcp_servers.{}", s.name);
        let pairs = match &s.transport {
            Transport::Stdio { command, args } => vec![
                (format!("{key}.command"), json!(command)),
                (format!("{key}.args"), json!(args)),
            ],
            Transport::Http { url } => vec![(format!("{key}.url"), json!(url))],
        };
        for (k, v) in pairs {
            out.push("-c".into());
            out.push(format!("{k}={v}"));
        }
    }
    out
}

/// The `mcpServers` of an ACP `session/new`. HTTP servers only go to agents that advertise
/// `mcpCapabilities.http`.
pub fn acp_servers(servers: &[McpServer], http: bool) -> Value {
    named(servers)
        .filter_map(|s| match &s.transport {
            Transport::Stdio { command, args } => Some(json!({
                "name": s.name, "command": command, "args": args, "env": []
            })),
            Transport::Http { url } => {
                http.then(|| json!({ "type": "http", "name": s.name, "url": url, "headers": [] }))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn servers() -> Vec<McpServer> {
        vec![
            McpServer::stdio(
                "rook-context",
                "/opt/rook/rookd",
                &["context-mcp", "--root", "/work/my \"app\""],
            ),
            McpServer::http("context7", "https://mcp.context7.com/mcp"),
        ]
    }

    #[test]
    fn claude_gets_inline_json() {
        let v: Value = serde_json::from_str(&claude_config(&servers())).unwrap();
        assert_eq!(
            v,
            json!({"mcpServers": {
                "rook-context": {"type": "stdio", "command": "/opt/rook/rookd", "args": ["context-mcp", "--root", "/work/my \"app\""]},
                "context7": {"type": "http", "url": "https://mcp.context7.com/mcp"}
            }})
        );
        assert_eq!(claude_config(&[]), r#"{"mcpServers":{}}"#);
    }

    #[test]
    fn codex_gets_toml_overrides() {
        assert_eq!(
            codex_overrides(&servers()),
            [
                "-c",
                r#"mcp_servers.rook-context.command="/opt/rook/rookd""#,
                "-c",
                r#"mcp_servers.rook-context.args=["context-mcp","--root","/work/my \"app\""]"#,
                "-c",
                r#"mcp_servers.context7.url="https://mcp.context7.com/mcp""#,
            ]
        );
    }

    #[test]
    fn acp_skips_http_servers_unless_the_agent_supports_them() {
        let with_http = acp_servers(&servers(), true);
        assert_eq!(
            with_http,
            json!([
                {"name": "rook-context", "command": "/opt/rook/rookd", "args": ["context-mcp", "--root", "/work/my \"app\""], "env": []},
                {"type": "http", "name": "context7", "url": "https://mcp.context7.com/mcp", "headers": []}
            ])
        );
        assert_eq!(acp_servers(&servers(), false).as_array().unwrap().len(), 1);
    }

    #[test]
    fn unsafe_names_are_dropped_everywhere() {
        let bad = vec![McpServer::stdio("a.b", "x", &[]), McpServer::http("", "u")];
        assert_eq!(claude_config(&bad), r#"{"mcpServers":{}}"#);
        assert!(codex_overrides(&bad).is_empty());
        assert_eq!(acp_servers(&bad, true), json!([]));
        assert!(valid_name("rook_context-2"));
    }
}
