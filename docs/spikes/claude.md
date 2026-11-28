# Spike: Claude Code

> Captured 2026-11-28 with `haiku`. Fixtures: `crates/rook-adapters/fixtures/claude/` (basic tool call,
> permission denied, subagent, SIGINT).

## Invocation

```bash
claude -p "<prompt>" --output-format stream-json --verbose \
  --model <model> --strict-mcp-config --mcp-config <rook-mcp.json>
```

- Put the prompt **directly after `-p`**. `--mcp-config` accepts several values and swallows a trailing prompt.
- `--input-format stream-json` keeps a session open for multi-turn and control messages (Phase 2).
- **Isolation gap:** the user's global hooks still run (5 hook events per run). Phase 2 must launch
  with Rook's own settings (`--settings` / setting sources) so user hooks, skills and plugins don't load.

## Event schema

NDJSON, one event per line. These are the types an adapter needs:

| Event                                                  | Use                                                                                                   |
| ------------------------------------------------------ | ----------------------------------------------------------------------------------------------------- |
| `system/init`                                          | `session_id`, `model`, `tools`, `mcp_servers[{name,status}]`, `permissionMode`, `claude_code_version` |
| `assistant`                                            | `message.id`, `content[]` (`text`, `tool_use{name,input}`), per-message `usage`                       |
| `user`                                                 | `tool_result` blocks                                                                                  |
| `system/permission_denied`                             | `tool_name`, `tool_use_id`, `message`                                                                 |
| `system/task_started/_progress/_updated/_notification` | subagent lifecycle                                                                                    |
| `rate_limit_event`                                     | plan windows                                                                                          |
| `result/success` or `result/error_during_execution`    | `usage`, `modelUsage`, `total_cost_usd`, `num_turns`, `permission_denials`, `subagent_stats`          |
| `system/hook_*`                                        | user hooks (noise for Rook)                                                                           |

## Subagents

Fully visible.

- The Task tool emits `system/task_started` with `task_id`, `tool_use_id`, `subagent_type`
  (for example `Explore`) and `spawn_depth`, followed by `task_progress`, `task_updated` and `task_notification`.
- The child's messages carry `parent_tool_use_id`. This is the edge in Rook's agent tree.
- The subagent's transcript is written to `~/.claude/projects/<encoded-cwd>/<session>/subagents/agent-<task_id>.jsonl`.
- `result.subagent_stats` summarizes spawned, completed and failed subagents.

## Approvals

Headless default mode **denies** writes. You get `system/permission_denied` (for Bash and Edit in the
test) and `result.permission_denials`, and NOTES.md was left unchanged. For Rook's approvals inbox, Phase 2
bridges through `--permission-prompt-tool` (an MCP tool served by `rookd`) or the stream-json control
protocol. Modes: `default`, `acceptEdits`, `plan`, `bypassPermissions`. Rook never uses bypass.

## Token usage

Reported.

- Each `assistant` message carries `usage` (`input`, `output`, `cache_read`, `cache_creation`).
  Deduplicate by `message.id`.
- **Trap:** `result.usage` covers **only the last turn**. In the subagent run it showed 27,498 tokens, while
  the session total was 114,196. A task's totals must come from `result.modelUsage`, which includes subagents, or from per-message sums.

## Cost

Reported. `result.total_cost_usd` and `modelUsage[model].costUSD`, for example $0.0038 for the basic read.
The figure is computed even on a subscription, so treat it as the equivalent API cost.

## Plan usage

Reported. `rate_limit_event.rate_limit_info.unifiedWindows` gives `five_hour` and `seven_day` with
`utilization` (0–1) and `resetsAt` (epoch seconds), plus overage status. Observed: 31% (5h) and 74% (7d).

## MCP injection

`--mcp-config <file|json>` together with `--strict-mcp-config` loads only Rook's servers. `init.mcp_servers` reports
the status of each server; a broken probe showed up as `failed`. The global MCP servers did not load.

## Cancel/Resume

SIGINT gives a final `result/error_during_execution` with zero usage, exit code 0, after about 2 s. Resume with
`--resume <session_id>` or `--continue`.

## Process memory

Peak tree RSS per headless session: **291–339 MB** (Node).

## Version

`2.1.332`. Pin it in the adapter, and re-run this spike whenever the version changes.

## Accuracy

The official source is Claude Code's own session transcripts (the per-message `usage` records, including the
subagent files), which is what usage tools read.

| Captured                       | Official                              | Delta | Tolerance |
| ------------------------------ | ------------------------------------- | ----- | --------- |
| 52,649 (basic, result)         | 52,649                                | 0%    | 2%        |
| 107,744 (edit, result)         | 107,744                               | 0%    | 2%        |
| 114,196 (subagent, modelUsage) | 114,196 (main + subagent transcripts) | 0%    | 2%        |
