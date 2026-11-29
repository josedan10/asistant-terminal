# Spike: Grok Build (xAI `grok` CLI)

> Captured 2026-11-29 with `grok 1.0.92` (model `grok-4.7`). Fixtures: `crates/rook-adapters/fixtures/grok/`
> (headless read, headless shell denied, SIGINT, ACP session with an approved subagent).
> Docs: [headless scripting](https://docs.x.ai/build/cli/headless-scripting) · [CLI reference](https://docs.x.ai/build/cli/reference).

## Invocation

```bash
grok --no-auto-update -p "<prompt>" --output-format streaming-json --cwd <dir> --no-memory \
     [--allow <rule>] [--deny <rule>] [--sandbox <profile>] [--tools <list>] [--max-turns <n>]
grok --no-auto-update agent stdio      # ACP over stdio (preferred for Rook: permissions round-trip)
```

- Install: `curl -fsSL https://x.ai/cli/install.sh | bash`. Auth: browser, `grok login --device-auth`, or `XAI_API_KEY`.
- Always pass `--no-auto-update` in automation (official guidance).
- Sessions live in `~/.grok/sessions`. Resume with `-r <id>`, `-c`, `-s <uuid>` or `--fork-session`.
- **Isolation gap:** `grok inspect` showed **97 global skills, 2 hooks and 3 agents** loaded from the user's setup, and
  ACP mode connected the user's global MCP servers (`engram` ready, `vercel` failed its handshake).
- Rook never passes `--always-approve` / `--yolo` / `--dangerously-skip-permissions`.

## Event schema

**Headless `streaming-json`** (NDJSON):

- `available_commands{tools[], commands[]}`
- `thought{data}`, `text{data}`
- `usage{usage{input_tokens, output_tokens, cache_read_input_tokens, cache_creation_input_tokens, reasoning_tokens}, signature}`
- `tool_call{toolCallId, title, kind (read|execute|task|…), status, toolName, rawInput}`
- `tool_call_update{toolCallId, status, content[], rawOutput, locations[]}`
- `end{stopReason (end_turn|cancelled), sessionId, requestId, cwd, usage | usage_is_incomplete}`

**ACP** (`grok agent stdio`):

- Standard methods: `initialize` (protocol 1), `authenticate{methodId: cached_token|xai.api_key}`,
  `session/new` (returns `sessionId`, `models`, `configOptions`), `session/prompt`, `session/update`
  (`agent_message_chunk`, `tool_call`, `tool_call_update`, `available_commands_update`, `session_info_update`),
  and `session/request_permission`.
- Rich `_x.ai/*` extensions: `session_notification` (`response_completed`, `turn_completed`, `subagent_*`,
  `pending_interaction`, `interaction_resolved`), `queue/changed`, `mcp/server_status`, `mcp_initialized`, `models/update`.
- Tool metadata per call: `x.ai/tool{name, kind, namespace, label, read_only}`.

## Subagents

Fully visible over ACP. The `spawn_subagent` tool (kind `task`) needs approval. Once approved, the stream has
`_x.ai/session_notification` → `subagent_spawned` / `subagent_progress` / `subagent_finished`, with `subagent_id`,
`attempt_id`, `parent_session_id` and `child_session_id`: the edges of Rook's agent tree. The CLI also has
`--no-subagents`.

## Approvals

**Safe default.** Headless runs **auto-cancel tools that need permission**: a shell `ls` and `spawn_subagent` failed
with "User cancelled the execution", `end.stopReason` was `cancelled`, and NOTES.md was untouched. Reads are allowed.
Over ACP, Grok sends `session/request_permission` with `allow_once` / `reject_once` options, so Rook's approvals inbox
answers them directly. That's the best approval integration of any agent tested. `--allow` and `--deny` rules exist,
but `--allow spawn_subagent` didn't match; the rule syntax is to verify in Phase 2.

## Token usage

Reported, per response (`usage` / `response_completed`), per turn (`turn_completed`) and on `end`.

- **Trap:** `session/prompt` `_meta` usage covers **only the last response** (26,105 tokens).
- **Accounting:** `turn_completed.inputTokens` = Σ(response `input_tokens` + `cache_read_input_tokens`): 43,201 +
  31,488 = **74,689**, which matches exactly.

## Cost

Reported in **`--output-format json`** mode: `total_cost_usd` (plus `total_cost_usd_ticks` and `modelUsage`). For example,
an AI review of a ~700-line diff cost **$0.57** with `grok-4.7-build-fast` at low effort. The `streaming-json`
and ACP streams carry tokens but no cost, so the adapter reads cost from the final JSON result or estimates it.

## Plan usage

Unverified: no plan or quota fields in either stream. To check: whether SuperGrok / X Premium limits are exposed
anywhere (`grok inspect`, the dashboard).

## MCP injection

ACP `session/new{mcpServers}` gives per-session servers, and `_x.ai/mcp/server_status` reports the status of each server
(a nice health signal that Codex lacks). Global servers come from `grok mcp add`, and those loaded too, so this is
an isolation gap.

## Cancel/Resume

SIGINT exits with code **130**, but still emits `end{stopReason:"cancelled", usage_is_incomplete:true}`. Resume:
`-r <id>` / `-c`, or ACP session ids.

## Process memory

**147–176 MB** peak: the lightest agent tested (native binary).

## Version

`grok 1.0.92 (b06756fd6256)`, model `grok-4.7`. Models: `grok-4.7`, `grok-4.7-build-fast`, `grok-4.6`, `grok-4.5`
(`grok models`). `grok-4.7` at default effort can reason for >10 min on large prompts, so use `--effort` and/or
`grok-4.7-build-fast` for bounded jobs.

## Grok Bot

Grok Bot is xAI's always-on cloud teammate (desktop, mobile, Slack, X). Its overview documents **no API, CLI or
webhook**, so Rook cannot launch or supervise Bots. But Bots support custom tooling via **MCP or APIs**, so a Grok Bot
can connect to **Rook's MCP gateway** (`MCP_GATEWAY.md`) like ChatGPT or Claude: it can read task status and queue tasks
under the same confirmation and scope rules.
