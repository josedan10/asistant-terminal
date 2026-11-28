# Spike: Cursor CLI

> **Unverified:** `cursor-agent` was not logged in on 2026-11-28 (`cursor-agent status` → "Not logged in").
> Everything below comes from `cursor-agent --help` (2026.01.23). Re-run the live capture after `cursor-agent login`.

## Invocation

`cursor-agent -p "<prompt>" --output-format stream-json [--stream-partial-output] [--model <m>]`.

## Event schema

Unverified: no live capture yet. `stream-json` exists, and `--stream-partial-output` adds text deltas.

## Subagents

Unverified: no subagent flag is documented in `--help`. Needs a live capture.

## Approvals

Unverified. Documented: `-f/--force` ("force allow commands unless explicitly denied"), `--sandbox <mode>`,
and `--approve-mcps`. Rook must never pass `--force`; it should use the sandbox plus its own policy engine.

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

`2026.01.23-916f423`.
