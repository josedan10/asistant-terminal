# Spike: Cursor CLI

> Captured 2026-11-28 with the **`agent`** command (2026.11.22). `cursor-agent` 2026.01.23 is an older install.
> Fixtures: `crates/rook-adapters/fixtures/cursor/` (basic in plan mode, default-mode edit, SIGINT).

## Invocation

```bash
agent -p "<prompt>" --output-format stream-json --trust --workspace <dir> --mode plan [--model <m>]
```

- `--trust` skips the workspace-trust prompt in headless runs. `--mode plan` keeps the run read-only.
- `--stream-partial-output` adds text deltas. Auth comes from `agent login` or `CURSOR_API_KEY` / `--api-key`.
- **Isolation gap:** the user's global `engram` MCP server loaded and was called (`mem_context`, a read).

## Event schema

NDJSON:

- `system/init{session_id, model ("Auto"), permissionMode, cwd, apiKeySource}`
- `user`
- `thinking/delta`, `thinking/completed`
- `assistant`
- `tool_call/started` and `tool_call/completed`, with `tool_call.{readToolCall|globToolCall|shellToolCall|editToolCall|
  mcpToolCall|getMcpToolsToolCall}{args, result}`
- `result/success{duration_ms, session_id, request_id, usage}`

## Subagents

N/A: not observed. Both runs were single-agent and no subagent event types appeared.

## Approvals

**Security finding: the default mode ran a shell command (`printf … >> NOTES.md`) and an edit with no approval**,
even without `--force`. Rook must always pass `--mode plan` for read-only tasks (and never `--force`), and its
policy engine is authoritative. `init.permissionMode` reports the active mode.

## Token usage

Reported. `result.usage{inputTokens, outputTokens, cacheReadTokens, cacheWriteTokens, reasoningTokens}`. Basic read:
25,151 in / 295 out / 7,424 cache read / 185 reasoning.

## Cost

Unavailable in the stream, so it is **estimated** from tokens. Cursor plans are request-based, so cost per request
also needs the plan's pricing.

## Plan usage

Unavailable in the stream. There are no plan or quota fields; Cursor's dashboard is the only source found.

## MCP injection

Global servers load by default (the user's `engram`). `--approve-mcps` auto-approves servers. Per-session
config through a Rook-owned workspace or profile `mcp.json` is unverified (Phase 2).

## Cancel/Resume

SIGINT exits with code **130** and **no `result`** event, so the cancelled turn's usage is lost (as with Codex).
Resume: `--resume [chatId]` / `--continue`.

## Process memory

**355–721 MB** peak.

## Version

`agent 2026.11.22-e9042b2`.
