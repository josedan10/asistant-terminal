# Spike: Codex

> Captured 2026-11-28. Fixtures: `crates/rook-adapters/fixtures/codex/` (basic tool call,
> read-only edit attempt, SIGINT).

## Invocation

```bash
codex exec --json --skip-git-repo-check --sandbox read-only|workspace-write \
  -c 'mcp_servers.<name>.command="…"' "<prompt>" < /dev/null
```

- Close stdin (`< /dev/null`), or Codex waits for "additional input from stdin".
- **Isolation gap:** the user's global MCP servers and skills load. In this spike the global `engram`
  server was called and **wrote session summaries into the user's memory store**, and 96 global skills
  overflowed the context, so a one-line read cost **57k input tokens**. Phase 2 must run with an isolated
  `CODEX_HOME` (seeded with auth only), or disable servers with `-c mcp_servers.<name>.enabled=false`.

## Event schema

NDJSON:

- `thread.started{thread_id}`, `turn.started`
- `item.started` / `item.completed` with `item.type` ∈ `command_execution{command,exit_code,status}`,
  `mcp_tool_call{server,tool,arguments}`, `agent_message{text}`, `error{message}` (also `file_change` and `reasoning`)
- `turn.completed{usage}`, `turn.failed`, top-level `error` (reconnect notices)

## Subagents

Not observed. The `exec --json` stream shows a single agent. Re-check the app-server protocol in Phase 2
before treating Codex as subagent-capable.

## Approvals

Exec mode has no interactive prompts. The sandbox decides: in `read-only`, the edit was not
performed and the agent said so. Rook enforces policy by choosing the sandbox (`read-only` /
`workspace-write`; never `danger-full-access`) plus its own policy engine. Interactive approvals belong to
the app-server / MCP-server modes, which are a Phase 2 evaluation.

## Token usage

Reported. `turn.completed.usage` = `input_tokens`, `cached_input_tokens`, `cache_write_input_tokens`,
`output_tokens`, `reasoning_output_tokens`. The session log `token_count` event repeats the same totals.

## Cost

Unavailable in the stream, so it is **estimated** from tokens and the versioned price table.

## Plan usage

Parsed from the log. `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` → `event_msg/token_count.rate_limits`:
`primary{used_percent, window_minutes:300, resets_at}` and `secondary{… 10080}`, plus `plan_type`.
Observed: 29% (5h) and 5% (weekly), plan `plus`.

## MCP injection

Per session with `-c 'mcp_servers.<name>.command=…'`, or a dedicated `CODEX_HOME`. A broken probe server
produced **no event**: failures are silent, so Rook must health-check its own MCP servers.

## Cancel/Resume

SIGINT exits with code 1 and **no `turn.completed`**. The cancelled turn's usage is only in the session log, and the
adapter must read it there. Resume: `codex exec resume <thread_id>` (to verify in Phase 2).

## Process memory

Peak tree RSS: **522–645 MB**, including the shell children Codex spawns.

## Version

`codex-cli 0.172.0`.

## Accuracy

Official source: Codex's own session log (`token_count.total_token_usage`).

| Captured                                     | Official                            | Delta | Tolerance |
| -------------------------------------------- | ----------------------------------- | ----- | --------- |
| 57,515 in / 45,312 cached / 160 out (stream) | 57,515 / 45,312 / 160 (session log) | 0%    | 2%        |
