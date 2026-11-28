# Spike: Gemini CLI

> Captured 2026-11-28. Fixture: `crates/rook-adapters/fixtures/gemini/acp-handshake-account-blocked.jsonl`.
> **Key finding:** for personal Google accounts, the backend rejects Gemini CLI: _"This client is no
> longer supported for Gemini Code Assist for individuals … migrate to the Antigravity suite"_. Rook should
> use **Antigravity** (`agy`) for personal Google accounts. Gemini CLI is only for API-key or Vertex setups.

## Invocation

```bash
gemini -p "<prompt>" -o stream-json --skip-trust --allowed-mcp-server-names <rook-servers…>
gemini --acp --skip-trust      # ACP over stdio
```

- Untrusted folders exit with code **55** unless you pass `--skip-trust` or `GEMINI_CLI_TRUST_WORKSPACE=true`.
- The user's config exports OpenTelemetry to `localhost:4317`, which is useful for the observe tier.

## Event schema

Unverified for `stream-json`: every headless run failed before any event. The error (`429 … check quota`)
appears **only on stderr**, with exit 1 and an empty stdout. The adapter must classify stderr and the exit code.
ACP (verified): `initialize` returns `protocolVersion: 1`, `authMethods`, `agentInfo` and `agentCapabilities`
(`loadSession`, prompt `image/audio/embeddedContext`, MCP `http/sse`).

## Subagents

Unverified: no session could start.

## Approvals

Unverified live. Documented: `--approval-mode default|auto_edit|yolo` and `-y/--yolo`. Rook uses `default`
and never yolo.

## Token usage

Unverified: no session could start.

## Cost

Unverified: no session could start.

## Plan usage

Unverified. Account blocks surface as the 429 on stderr and the ACP `session/new` error (−32000). The adapter
maps both to "plan exhausted / blocked".

## MCP injection

`--allowed-mcp-server-names` filters the global servers (it blocked the user's `engram`). ACP `session/new`
takes an `mcpServers` list, so per-session injection is native.

## Cancel/Resume

Unverified for cancel. Resume: `-r/--resume latest|<n>`. ACP `loadSession` is supported.

## Process memory

**440–480 MB** peak, even though the runs failed at startup.

## Version

`0.71.1`.
