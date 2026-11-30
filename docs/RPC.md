# rookd IPC (JSON-RPC 2.0)

`rookd` listens on `$ROOK_HOME/run/rookd.sock`: a Unix socket with mode 0600, in a 0700 directory, open only to peers with the same uid. Each message is one JSON object per line, up to 1 MiB. Every connection must call `rook.hello` first. Params are never logged.

## Methods

| Method            | Params                                                                                                                                                                                      | Result                                                                              |
| ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| `rook.hello`      | `{protocolVersion: 1}`                                                                                                                                                                      | `{daemonVersion, protocolVersion}`                                                  |
| `daemon.status`   | none                                                                                                                                                                                        | `{pid, version, uptimeMs, sessions, running}`                                       |
| `daemon.shutdown` | none                                                                                                                                                                                        | `{ok}`. Running sessions are stopped                                                |
| `sessions.list`   | none                                                                                                                                                                                        | stored session rows                                                                 |
| `events.tail`     | `{sessionId?, limit? (1..=500)}`                                                                                                                                                            | `[{seq, event}]`, oldest first                                                      |
| `usage.rollups`   | `{scope: "session"\|"task"\|"day", key?, limit? (1..=500)}`                                                                                                                                 | `{priceVersion, rows}`                                                              |
| `usage.plans`     | none                                                                                                                                                                                        | latest plan-window reading per provider, account and window (`PlanUsageSnapshot[]`) |
| `sessions.start`  | PTY: `{agent, command: [argv], …}` · structured: `{adapter: "claude" \| "codex", prompt, model?, sandbox?, …}`; both take `cwd, worktree?, env?, task?, isolate?` (PTY also `rows?, cols?`) | `{sessionId, pid, isolated, adapter}`                                               |
| `sessions.live`   | none                                                                                                                                                                                        | `[{id, agent, pid, isolated, state, usage}]`                                        |
| `sessions.attach` | `{sessionId}`                                                                                                                                                                               | `{state, replay}` (base64 scrollback)                                               |
| `sessions.detach` | `{sessionId}`                                                                                                                                                                               | `{ok}`. The session keeps running                                                   |
| `sessions.input`  | `{sessionId, text}`                                                                                                                                                                         | `{ok}`                                                                              |
| `sessions.stop`   | `{sessionId}`                                                                                                                                                                               | `{stoppedWith}`                                                                     |

`cwd` and `worktree` must be absolute paths. `stoppedWith` is the step that ended the process tree: `interrupt`, `terminate`, `kill` or `already_exited`. `usage` is `{processes, rssBytes, cpuPct}`, sampled every 2 s.

`isolate` defaults to `true` (see Session safety).

**Structured sessions** (`adapter`) run the agent on pipes instead of a PTY. Its stdout (NDJSON) goes through the adapter, which publishes normalized events: tool calls and results, permission denials, subagents as child sessions (`<sessionId>:<taskId>`, with `parentId`), plan windows and usage. `sessions.attach` streams the agent's stderr, and `sessions.input` returns -32013. The prompt must not start with `-`, because it is passed as an argument, and `model` must be a plain model id. For Claude Code, usage comes from the final `result.modelUsage`, which includes subagents, and its cost is recorded as reported. If the run ends without a result, the per-message usage is summed and the cost is estimated.

For Codex (`codex exec --json`), `sandbox` is `read-only` (default) or `workspace-write`; `danger-full-access` is never used, and `sandbox` is rejected for other adapters. The stream has no model name, no cost and no plan windows, so when the run ends rookd reads the thread's rollout log (`$CODEX_HOME/sessions/…/rollout-*-<threadId>.jsonl`, `CODEX_HOME` defaulting to `~/.codex` in the session's environment). The log adds the model, the 5h and weekly plan windows (`source: parsed_log`), and the usage of a turn that a SIGINT cut short. Cached input is counted as `cacheRead`, apart from `inputTokens`. The cost is estimated from the price table, and stays unpriced while the table has no entry for the model.

Each `usage.rollups` row has a `key` (session id, task or UTC day `YYYY-MM-DD`), a `model`, `turns`, token totals, `costUsd` (reported by the agent), `costEstimatedUsd` (from the price table) and `unpricedTurns` (no cost known). Reported and estimated costs are never mixed.

## Notifications (after `sessions.attach`)

- `session.output {sessionId, data}`: PTY bytes, base64.
- `session.lagged {sessionId, dropped}`: this viewer fell behind and some output was skipped.
- `session.exit {sessionId, state}`: the session ended (`done`, `failed` or `stopped`).

Notifications start after the attach reply, so the replay and the live output have no gap.

## Errors

| Code   | Meaning                                                           |
| ------ | ----------------------------------------------------------------- |
| -32700 | Parse error                                                       |
| -32600 | Invalid request, or a frame over 1 MiB (the connection is closed) |
| -32601 | Unknown method                                                    |
| -32602 | Invalid params                                                    |
| -32603 | Internal error                                                    |
| -32002 | `rook.hello` required                                             |
| -32003 | Protocol version mismatch                                         |
| -32010 | Policy denied (for example, `cwd` outside the worktree)           |
| -32011 | Needs approval (no policy rule matches; approvals come later)     |
| -32012 | Unknown session                                                   |
| -32013 | Session not running, or it takes no input (structured session)    |

## Session safety

- **Environment:** children get only `PATH, HOME, USER, LOGNAME, SHELL, LANG, LC_ALL, LC_CTYPE, TMPDIR, TZ`, plus `TERM`, `COLORTERM`, `ROOK_SESSION_ID` and the request's `env`. Daemon secrets are never inherited.
- **Policy:** rules live in `$ROOK_HOME/policy.json` (`{"rules":[{"command":"codex","decision":"allow"}]}`). The first rule whose `command` equals `argv[0]` decides. Without a match the decision is `ask`. A `cwd` outside the worktree is always denied. Without a policy file, only the agent CLIs `claude`, `codex`, `agent`, `grok` and `gemini` are allowed.
- **Isolated profiles:** Claude Code runs with `--strict-mcp-config --mcp-config <empty>` and `--setting-sources project,local`, so the user's MCP servers, settings and hooks are not loaded. `codex exec` runs with `--ignore-user-config`, which skips `config.toml` while auth is unchanged. Credentials are never copied or moved. Other CLIs, and interactive `codex`, report `isolated: false`.
- **Prices:** cost is estimated from a versioned price table (`builtin-2026-11-03`: Anthropic API prices). `$ROOK_HOME/prices.json` (`{"version":"…","models":{"id":{"input":…,"output":…,"cacheRead":…,"cacheWrite":…}}}`, USD per 1M tokens) replaces it. A model with no known price stays unpriced.
- **Stop:** `SIGINT`, then `SIGTERM` (2 s grace each), then `SIGKILL`, applied to every process in the session's tree and Unix session. Leftover processes are also cleaned up when the root exits on its own.
