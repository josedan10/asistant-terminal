# Spike: Antigravity

> Captured 2026-11-28. Fixtures: `crates/rook-adapters/fixtures/antigravity/` (basic with subagent, SIGINT).
> **Key finding:** Antigravity has a real CLI, `agy` (`~/.gemini/bin/agy`). It is a tier-1 agent, not observe-only.

## Invocation

```bash
~/.gemini/bin/agy -p "<prompt>" --output-format stream-json --disable-slash-commands \
  --mode plan|accept-edits|auto  [--sandbox]  [--settings '<json>']  [--print-timeout 120s]
~/.gemini/bin/agy acp            # ACP stdio server
```

Also available: `--conversation <id>` / `-c` (resume), `--model`, `--effort`, `--input-format stream-json`, and
`agentapi` (`new-conversation`, `send-message`, `get-conversation-metadata`) for a running IDE.

## Event schema

NDJSON:

- `{event:"init", conversation_id, init{cwd, permission_mode, tools[60]}}`
- `{event:"step_update", step_update{step_index, state ACTIVE|DONE, step_type user_input|agent_response|subagent|system_message, text_delta, usage, duration_seconds, subagent_info}}`
- Tool steps (seen 2026-12-07): `step_type: "tool"` with `tool_name` (`read_file`, `run_command`, …) and
  `tool_info{name, parameters, output | error{type, message}}`. Parameters are `PascalCase` (`Path`,
  `CommandLine`). A step is `ACTIVE`, then `DONE` or `ERROR`; a headless permission denial is an `ERROR`.
- `{event:"result", result{status SUCCESS|ERROR, error, response, num_turns, usage}}`

## Subagents

Visible. `step_type: "subagent"` with `tool_name: "invoke_subagent"` and `subagent_info.subagents[{type_name,
role, initial_prompt}]`. It spawned a "research" subagent even for a one-line read. Off-stream, the
`~/.gemini/antigravity/conversation_summaries.db` table `conversation_parents(conversation_id, parent_id)`
records the tree.

**A `subagent` step is `DONE` when the subagent is dispatched, not when it has finished** (seen 2026-12-08,
about 0.4 s). In print mode the parent may then end its turn ("I'll share the findings once it reports back"):
`agy` exits and cancels the subagent, and the run is a `SUCCESS` with a one-line response and no work done. A parent that
waits sees a `system_message` step when the subagents report back (the recorded fixture). The `result` carries
`denied_actions[{action, display_name}]`, such as the `Bash` command a subagent was refused. Rook shows a child as running
until that `system_message`, stops it (with an error on the run) when the run ends first, and reports `denied_actions`.
`init.permission_mode` reads `request-review` whatever `--mode` is; `--mode plan` with `--disable-slash-commands` prints
`warning: --mode plan has no effect while slash command expansion is disabled`, but a run without that flag ended the same way.

To see what `agy` really printed, start `rookd` with `ROOK_RAW_LOG=1`: each structured session's lines are copied to
`<home>/raw-logs/<session id>.jsonl` (private to the user, 8 MiB at most). The lines are the whole transcript, so keep
them out of the repository.

## Approvals

**Security finding: the default print mode edited `NOTES.md` without asking.** Rook must always pass
an explicit restricted `--mode` (`plan` for read-only tasks) and/or `--sandbox`, and run its own policy engine.
`init.permission_mode` reports the active mode, and the tools include `ask_permission` and `list_permissions`.

## Token usage

Reported per step and in `result.usage{input_tokens, output_tokens, thinking_tokens, cache_read_tokens,
total_tokens}`. The DONE steps add up exactly to the result's 25,480 input tokens.

## Cost

Unavailable in the stream, so it is **estimated** from tokens.

## Plan usage

Unverified: no quota fields in the stream. The observe tier (local SQLite and protobuf state) may hold it, but
decoding it is brittle.

## MCP injection

Global: `~/.gemini/antigravity/mcp_config.json`. Per session: probably `--settings` (session-only, never saved)
or ACP `session/new`, which needs verifying in Phase 2.

## Cancel/Resume

SIGINT gives `result{status:"ERROR", error:"interrupted"}` **including usage** (21,110 input tokens), and exits with code 1. This is
better than Claude or Codex, which lose cancelled usage. Resume: `--conversation <id>` / `-c`.

## Process memory

**244–410 MB** peak.

## Version

`agy 1.5.19`.
