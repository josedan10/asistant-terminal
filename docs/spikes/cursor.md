# Spike: Cursor CLI

> **Unverified:** the Cursor CLI was not logged in on 2026-11-28 (`agent status` → "Not logged in").
> Use the **`agent`** command (2026.11.22). `cursor-agent` is an older install (2026.01.23). Everything below comes
> from `agent --help`. Re-run the live capture after `agent login` or with `CURSOR_API_KEY` / `--api-key`.

## Invocation

`agent -p "<prompt>" --output-format stream-json --trust --workspace <dir> --mode plan [--stream-partial-output] [--model <m>]`.
`--trust` skips the workspace-trust prompt in headless runs. `--mode plan` keeps it read-only.

## Event schema

Unverified: no live capture yet. `stream-json` exists, and `--stream-partial-output` adds text deltas.

## Subagents

Unverified: no subagent flag is documented in `--help`. Needs a live capture.

## Approvals

Unverified. Documented: `--mode plan`, `-f/--force` ("force allow commands unless explicitly denied"),
`--sandbox <mode>`, and `--approve-mcps`. Rook must never pass `--force`; it should use the sandbox plus its own policy engine.

## Token usage

Unverified: no live capture yet.

## Cost

Unverified: no live capture yet.

## Plan usage

Unverified: no live capture yet. Cursor plans are request-based, so this probably needs an estimate or the dashboard.

## MCP injection

Unverified. `--approve-mcps` exists; how per-session config works is unknown.

## Cancel/Resume

Unverified for cancel. Resume: `--resume [chatId]` and `--continue` are documented.

## Process memory

Unverified: not measured, because no session could start.

## Version

`agent 2026.11.22-e9042b2` (`cursor-agent 2026.01.23` is an older install).
