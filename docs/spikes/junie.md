# Spike: Junie

> Captured 2026-11-28. Fixture: `crates/rook-adapters/fixtures/junie/account-error.jsonl`.
> **Blocked by the JetBrains account:** the backend returned `400 FIRST_LAST_NAME_INVALID` ("first/last name
> can't be empty"), and the license showed `NONE`. Fill in the profile name and check the Junie license, then re-run.

## Invocation

```bash
junie --output-format=json-stream --mcp-default-locations=false --config-default-locations=false "<task>"
junie --acp                       # ACP server
```

Other relevant flags: `--session-id`, `--resume`, `--fork-session`, `--allowed-tools`, `--provider` (BYOK),
`--model`, `--input-format json`, `--json-output-file`.

## Event schema

json-stream: `session{sessionId}`, `system{message, details}`, `error{message, errorCode}` (for example
`ExitEarly`), and a final `result{llmUsage[], status, errors[]}`.

## Subagents

Unverified: the account error stopped the run before any agent work.

## Approvals

Unverified live. `--allowed-tools` restricts tools, including MCP tools (`mcp_<server>_<tool>`). Rook passes an
explicit allowlist.

## Token usage

Unverified. `result.llmUsage` is an array; it was empty because no model call succeeded.

## Cost

Unverified: no model call succeeded.

## Plan usage

Unverified. License and account state are visible only in Junie's log (`license_type=NONE`).

## MCP injection

`--mcp-default-locations=false` plus `--mcp-location <dir>` gives per-session servers. **Isolation gap:**
installed _extensions_ still load. The user's engram extension hook ran and failed (exit 126) even with
default locations disabled.

## Cancel/Resume

SIGINT exits with code **130** and no `result` event. Resume: `--resume` or `--session-id <id>`.

## Process memory

**277–288 MB** peak (JVM).

## Version

`26.11.3 (4171.7)`.
