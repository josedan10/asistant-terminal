# rookd IPC (JSON-RPC 2.0)

`rookd` listens on `$ROOK_HOME/run/rookd.sock`: a Unix socket with mode 0600, in a 0700 directory, open only to peers with the same uid. Each message is one JSON object per line, up to 1 MiB. Every connection must call `rook.hello` first. Params are never logged.

## Methods

| Method              | Params                                                                                                                                                                                                | Result                                                                                                                                                    |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `rook.hello`        | `{protocolVersion: 1}`                                                                                                                                                                                | `{daemonVersion, protocolVersion}`                                                                                                                        |
| `daemon.status`     | none                                                                                                                                                                                                  | `{pid, version, uptimeMs, sessions, running}`                                                                                                             |
| `daemon.shutdown`   | none                                                                                                                                                                                                  | `{ok}`. Running sessions are stopped                                                                                                                      |
| `sessions.list`     | none                                                                                                                                                                                                  | stored session rows                                                                                                                                       |
| `events.tail`       | `{sessionId?, limit? (1..=500)}`                                                                                                                                                                      | `[{seq, event}]`, oldest first                                                                                                                            |
| `events.page`       | `{sessionId, beforeSeq?, limit? (1..=500, default 100)}`                                                                                                                                              | `{events: [{seq, event}], nextBefore}`: events before `beforeSeq` (newest when absent), oldest first; `nextBefore` is `null` on the first page of history |
| `usage.rollups`     | `{scope: "session"\|"task"\|"day", key?, limit? (1..=500)}`                                                                                                                                           | `{priceVersion, rows}`                                                                                                                                    |
| `usage.plans`       | none                                                                                                                                                                                                  | latest plan-window reading per provider, account and window (`PlanUsageSnapshot[]`)                                                                       |
| `sessions.start`    | PTY: `{agent, command: [argv], …}` · structured: `{adapter: "claude" \| "codex" \| "grok", prompt, model?, sandbox?, …}`; both take `cwd, worktree?, env?, task?, isolate?` (PTY also `rows?, cols?`) | `{sessionId, pid, isolated, adapter}`                                                                                                                     |
| `sessions.live`     | none                                                                                                                                                                                                  | `[{id, agent, pid, isolated, state, usage}]`                                                                                                              |
| `sessions.attach`   | `{sessionId}`                                                                                                                                                                                         | `{state, replay}` (base64 scrollback)                                                                                                                     |
| `sessions.detach`   | `{sessionId}`                                                                                                                                                                                         | `{ok}`. The session keeps running                                                                                                                         |
| `sessions.input`    | `{sessionId, text}`                                                                                                                                                                                   | `{ok}`                                                                                                                                                    |
| `approvals.list`    | none                                                                                                                                                                                                  | `{approvals: [{id, sessionId, parentId, rootId, agent, tool, action, risk, canAllow, createdAt, expiresAt}]}`, oldest first                               |
| `approvals.resolve` | `{id, allow}`                                                                                                                                                                                         | `{ok}`. The agent gets the answer at once                                                                                                                 |
| `sessions.stop`     | `{sessionId}`                                                                                                                                                                                         | `{stoppedWith}`                                                                                                                                           |
| `board.subscribe`   | `{limit? (1..=1000, default 200)}`                                                                                                                                                                    | `{cards, seq}`: the Mission Control board (see below), then `board.delta` / `board.reset` notifications                                                   |
| `board.unsubscribe` | none                                                                                                                                                                                                  | `{ok}`                                                                                                                                                    |

`cwd` and `worktree` must be absolute paths. `stoppedWith` is the step that ended the process tree: `interrupt`, `terminate`, `kill` or `already_exited`. `usage` is `{processes, rssBytes, cpuPct}`, sampled every 2 s.

`isolate` defaults to `true` (see Session safety).

**Structured sessions** (`adapter`) run the agent on pipes instead of a PTY. Its stdout (NDJSON) goes through the adapter, which publishes normalized events: tool calls and results, permission denials, subagents as child sessions (`<sessionId>:<taskId>`, with `parentId`), plan windows and usage. `sessions.attach` streams the agent's stderr, and `sessions.input` returns -32013. The prompt must not start with `-`, because it is passed as an argument, and `model` must be a plain model id. For Claude Code, usage comes from the final `result.modelUsage`, which includes subagents, and its cost is recorded as reported. If the run ends without a result, the per-message usage is summed and the cost is estimated.

For Codex (`codex exec --json`), `sandbox` is `read-only` (default) or `workspace-write`; `danger-full-access` is never used, and `sandbox` is rejected for other adapters. The stream has no model name, no cost and no plan windows, so when the run ends rookd reads the thread's rollout log (`$CODEX_HOME/sessions/…/rollout-*-<threadId>.jsonl`, `CODEX_HOME` defaulting to `~/.codex` in the session's environment). The log adds the model, the 5h and weekly plan windows (`source: parsed_log`), and the usage of a turn that a SIGINT cut short. Cached input is counted as `cacheRead`, apart from `inputTokens`. The cost is estimated from the price table, and stays unpriced while the table has no entry for the model.

For Grok (`grok --no-auto-update agent stdio`), Rook speaks the Agent Client Protocol over stdin and stdout: `initialize`, `authenticate` only with a login the user already made with `grok` (`cached_token`; API keys are never put in the agent's environment), `session/new` with no MCP servers, then one `session/prompt`. Rook offers the agent no file system or terminal access. When the turn ends, Rook closes stdin and stops the agent if it is still running 5 s later. Grok picks its own model, so `model` and `sandbox` are rejected. Subagents come from Grok's `_x.ai` notifications and become child sessions (`<sessionId>:<childSessionId>`). Usage is the root turn's total, which includes subagents, with the cost Grok reports (ticks, 10^10 per USD).

**Approvals.** An agent's permission request (ACP `session/request_permission`) is settled by the policy's tool rules, or waits in the inbox. While anything waits, the root session is `needs_approval`. `approvals.resolve` answers it: `allow` picks the agent's one-time allow (never "always"), anything else denies. A request that offers no one-time allow can only be denied (`allow: true` returns -32602). Unanswered requests are denied after the policy's timeout (default 600 s), and when the session ends or is stopped. Each request is recorded as an `approval_request` event and its outcome as an `approval_resolved` event (`by: user | policy | timeout | session_ended`).

Each `usage.rollups` row has a `key` (session id, task or UTC day `YYYY-MM-DD`), a `model`, `turns`, token totals, `costUsd` (reported by the agent), `costEstimatedUsd` (from the price table) and `unpricedTurns` (no cost known). Reported and estimated costs are never mixed.

## Board

`board.subscribe` gives a viewer the Mission Control board: one `SessionCard` per session for the newest `limit` root sessions and all their subagents (`id, parentId?, rootId, agent, state, task?, cwd, model?, step?, createdAt, updatedAt, tokens {input, output, cacheRead, cacheWrite, reasoning}, costUsd, costEstimatedUsd, unpricedTurns, pendingApprovals, rssBytes?, cpuPct?, isolated?, lastError?, children}`). `step` is the latest tool call or progress step while the session runs. Tokens and costs come from the session's usage rollups; reported (`costUsd`) and estimated (`costEstimatedUsd`) costs are kept apart. `pendingApprovals` counts on the session that asked. Memory and CPU are sampled every 2 s for running sessions. One feed per connection; a second `board.subscribe` returns -32602. The board is built only while someone watches, so an idle daemon keeps none in memory.

## Notifications

After `board.subscribe`:

- `board.delta {cards, removed}`: the cards that changed (whole cards) and the ids that left the board (the oldest finished roots when it is full). At most one every 100 ms; nothing is sent when nothing changed.
- `board.reset {cards, seq}`: this viewer fell behind; replace the whole board.

After `sessions.attach`:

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
| -32011 | Needs approval: no policy rule matches the command                |
| -32012 | Unknown session                                                   |
| -32013 | Session not running, or it takes no input (structured session)    |
| -32014 | Unknown approval (already answered, timed out, or never existed)  |

## Session safety

- **Environment:** children get only `PATH, HOME, USER, LOGNAME, SHELL, LANG, LC_ALL, LC_CTYPE, TMPDIR, TZ`, plus `TERM`, `COLORTERM`, `ROOK_SESSION_ID` and the request's `env`. Daemon secrets are never inherited.
- **Policy:** rules live in `$ROOK_HOME/policy.json` (`{"rules":[{"command":"codex","decision":"allow"}]}`). The first rule whose `command` equals `argv[0]` decides. Without a match the decision is `ask`. A `cwd` outside the worktree is always denied. Without a policy file, only the agent CLIs `claude`, `codex`, `agent`, `grok` and `gemini` are allowed.
- **Tool rules:** the same file settles agents' permission requests: `"tools":[{"tool":"grep","decision":"allow"},{"tool":"spawn_subagent","decision":"deny"}]`. The first rule whose `tool` equals the tool's name decides; without one, the request waits in the approvals inbox for `approvalTimeoutSecs` (default 600). By default every tool asks.
- **Isolated profiles:** Claude Code runs with `--strict-mcp-config`, an inline `--mcp-config` holding only Rook's servers (below), `--allowedTools mcp__<server>` for exactly those servers, and `--setting-sources project,local`, so the user's MCP servers, settings and hooks are not loaded. `codex exec` runs with `--ignore-user-config`, which skips `config.toml` while auth is unchanged, plus `-c mcp_servers.<name>.…` for Rook's servers. ACP agents get the servers in `session/new` (HTTP ones only when the agent advertises `mcpCapabilities.http`). Credentials are never copied or moved. Other CLIs, and interactive `codex`, report `isolated: false`. Sessions started with `isolate: false` get nothing added.
- **Context servers:** every isolated agent gets `rook-context` (`rookd context-mcp --root <cwd>`, run from the daemon's own binary): `repo_map` (tree-sitter outline of Rust, TypeScript, JavaScript, Python and Go, cut to a token budget), `search` (ripgrep's engine) and `read_file` (line ranges, capped at 2000 lines / 100 KiB). They only see files in scope: `.gitignore`, `.ignore` and `.rookignore` from the cwd down, never `.git/`, and never credential files (`.env*` except templates such as `.env.example`, keys and certificates, `.npmrc`, `.netrc`, `.ssh/`, `.aws/`, …) whatever the ignore files say. Out-of-scope paths look missing. The server can also be run by hand: `rookd context-mcp --root <dir>` speaks MCP on stdio.
- **Context7:** library docs from the remote endpoint `https://mcp.context7.com/mcp`, off by default. List project directories in the policy to opt in: `"context7Projects":["/Users/me/code/app"]`; sessions whose cwd is inside one get it. A repository cannot opt itself in. Rook sends nothing to Context7 itself. Its tools take library names and topics, but what an agent types into a query is up to the agent, so only opt in projects where that is acceptable.
- **Prices:** cost is estimated from a versioned price table (`builtin-2026-11-03`: Anthropic API prices). `$ROOK_HOME/prices.json` (`{"version":"…","models":{"id":{"input":…,"output":…,"cacheRead":…,"cacheWrite":…}}}`, USD per 1M tokens) replaces it. A model with no known price stays unpriced.
- **Stop:** `SIGINT`, then `SIGTERM` (2 s grace each), then `SIGKILL`, applied to every process in the session's tree and Unix session. Leftover processes are also cleaned up when the root exits on its own.
