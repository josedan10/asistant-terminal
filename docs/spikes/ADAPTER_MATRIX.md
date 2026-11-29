# Adapter matrix

> From the Phase 0 spikes (2026-11-28). Tier: 1 = structured stream, 2 = PTY, 3 = observe-only.
> Usage values: `reported` · `parsed_log` · `provider_api` · `estimated` · `unavailable` · `unverified`.
> ACP: `yes` = native, `adapter` = via a third-party adapter (unverified), `no`.

| Agent       | Tier | Version                                          | Interface                                                     | ACP     | Tokens     | Cost       | Plan window |
| ----------- | ---- | ------------------------------------------------ | ------------------------------------------------------------- | ------- | ---------- | ---------- | ----------- |
| claude      | 1    | 2.1.332                                          | `-p --output-format stream-json --verbose`                    | adapter | reported   | reported   | reported    |
| codex       | 1    | 0.172.0                                          | `exec --json` + session log                                   | adapter | reported   | estimated  | parsed_log  |
| cursor      | 1    | 2026.11.22                                       | `agent -p --output-format stream-json`                        | no      | reported   | estimated  | unavailable |
| gemini      | 1    | 0.71.1                                           | `--acp` / `-o stream-json` (API-key accounts only)            | yes     | unverified | unverified | unverified  |
| junie       | 1    | 26.11.3                                          | `--output-format=json-stream` / `--acp`                       | yes     | unverified | unverified | unverified  |
| grok        | 1    | 1.0.92                                           | `grok -p --output-format streaming-json` / `grok agent stdio` | yes     | reported   | reported   | unverified  |
| local       | 1    | codex 0.172.0 / opencode 1.2.24 + ollama 0.40.19 | `codex exec --oss --json` / `opencode run --format json`      | no      | reported   | reported   | unavailable |
| antigravity | 1    | 1.5.19                                           | `agy -p --output-format stream-json` / `agy acp`              | yes     | reported   | estimated  | unverified  |

## ACP verdict

ACP is **native in Gemini CLI, Junie, Antigravity and Grok**, and its handshake works (Gemini: protocol 1, `loadSession`,
MCP over http/sse). But ACP does **not standardize usage, cost or plan windows**, and those are Rook's core
data. So:

1. **Phase 2 builds native stream adapters for Claude Code and Codex.** They have the richest data: plan windows,
   subagent trees, cost.
2. **Add one generic ACP client adapter** for Grok, Junie, Antigravity, Gemini and future agents (Grok's ACP is the reference: permission requests
   round-trip to Rook, and `_x.ai` extensions carry usage and the subagent tree) (one adapter, many agents).
   Supplement it with the agent's own stream for usage where it has one (Antigravity's stream-json reports tokens).
3. Revisit ACP for Claude and Codex only if the adapters lose fidelity.

## Unblock list

| Agent  | Blocker                                    | Action                                                             |
| ------ | ------------------------------------------ | ------------------------------------------------------------------ |
| gemini | Personal accounts no longer supported      | Use Antigravity, or an API key / Vertex                            |
| junie  | JetBrains profile name empty; license NONE | Fill in the name at account.jetbrains.com; check the Junie license |
| local  | `llama3.1` 8B can't drive agent tools      | Pull a tool-capable coder model; `num_ctx` ≥ 16k                   |
