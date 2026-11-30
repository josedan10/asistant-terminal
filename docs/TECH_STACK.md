# Tech Stack

The decided stack for every part of Rook. Versions are the latest stable releases checked on
**2026-11-27** (npm and crates.io); pin exact versions in lockfiles. Items marked 🔬 must be
confirmed by a Phase 0 spike before we depend on them.

**Every dependency is pinned to an exact version:** npm `x.y.z`, Cargo `=x.y.z`, GitHub Actions by commit SHA, and git dependencies by `rev`. `pnpm add` saves exact versions (`savePrefix: ""`). The `exact-versions` check enforces this in CI. Dependabot proposes the bumps.

Selection rules: **low memory first**, one language per layer, official SDKs over community ones,
and every dependency must pass `cargo-deny` / OSV.

## Repo layout (monorepo)

```text
asistant-terminal/
├── crates/
│   ├── rookd/          # background daemon: sessions, PTY, store, runner, policy, sync client, MCP
│   ├── rook-client/    # small blocking IPC client + Rook home paths (CLI, desktop, bench)
│   ├── rook-protocol/  # shared types (AgentEvent, Task, Command…) → exported to TS via ts-rs
│   ├── rook-adapters/  # one module per agent kind + fixture-based tests
│   ├── rook-context/   # Context Broker: tree-sitter repo map, packs, ignore rules
│   └── rook-relay/     # cloud relay service: daemon WSS, remote MCP endpoint
├── apps/
│   ├── desktop/          # Tauri 2 shell + React UI (an IPC client of rookd)
│   └── mobile/           # Expo / React Native app
├── packages/
│   ├── protocol/         # generated TS types + zod schemas for untrusted boundaries
│   └── ui-core/          # shared TS logic (stores, formatters) for desktop and mobile
├── supabase/             # migrations, RLS policies, edge functions (push)
├── docs/
└── justfile              # task runner entry point
```

## Toolchain

| Tool               | Choice                                        | Notes                                                   |
| ------------------ | --------------------------------------------- | ------------------------------------------------------- |
| Rust               | stable, edition 2024, Cargo workspace         | Installed (1.100)                                       |
| Node               | **24 LTS** (via nvm, pinned in `.nvmrc`)      | Installed (24.22)                                       |
| JS package manager | **pnpm** workspaces                           | Already installed                                       |
| Task runner        | **just**                                      | One `just dev`, `just test`, `just bench`, `just audit` |
| Python             | **uv** (optional: user-installed MCP servers) | Already installed                                       |
| Git hooks          | **lefthook**                                  | fmt, lint, gitleaks on commit                           |
| Commits            | Conventional Commits                          | Changelogs later                                        |

## Daemon & core (Rust): `rookd`

| Concern                 | Crate                                                    | Version | Why                                                                                                          |
| ----------------------- | -------------------------------------------------------- | ------- | ------------------------------------------------------------------------------------------------------------ |
| Async runtime           | `tokio`                                                  | 1.54    | Standard                                                                                                     |
| PTY                     | `portable-pty`                                           | 0.9     | From WezTerm, cross-platform. Stable but rarely updated, so it is wrapped behind our own trait               |
| Local IPC               | `tokio` Unix socket (`interprocess` later for Windows)   | 1.54    | JSON-RPC 2.0, one message per line (≤ 1 MiB); socket 0600 in a 0700 dir; same-uid peers only                 |
| Storage                 | `rusqlite` (bundled, WAL), own `user_version` migrations | 0.43    | One writer thread. `rusqlite_migration` dropped: it pins an older rusqlite, and two SQLite builds can't link |
| Serialization           | `serde`, `serde_json`                                    | latest  |                                                                                                              |
| Type export to TS       | `ts-rs`                                                  | 12.0    | Rust structs are the single source of truth for the protocol                                                 |
| MCP (server and client) | **`rmcp`** (official Rust MCP SDK)                       | 3.12    | Internal rook MCP + external gateway (stdio, Streamable HTTP)                                                |
| Process/resource stats  | `sysinfo`                                                | 0.40    | RSS/CPU per process tree                                                                                     |
| Keep awake              | `keepawake`                                              | 0.6     | Cross-platform sleep inhibition while tasks run                                                              |
| Run as a service        | `service-manager`                                        | 0.11    | launchd / systemd / Windows service install                                                                  |
| Secrets                 | `keyring`                                                | 4.2     | OS keychain for device and sync tokens                                                                       |
| WebSocket client        | `tokio-tungstenite` (rustls)                             | 0.30    | Outbound connection to the relay                                                                             |
| HTTP client             | `reqwest` (rustls)                                       | latest  |                                                                                                              |
| Repo map                | `tree-sitter` + grammar crates                           | 0.27    | Context Packs                                                                                                |
| Git                     | `git` CLI (worktrees, push) + `gix` for fast reads       | —       | The CLI is the most reliable for worktrees                                                                   |
| File watching           | `notify`                                                 | latest  | Observe-only adapter, config reloads                                                                         |
| Sandbox (Linux)         | `landlock`                                               | 0.4     | Plus `bubblewrap` when present                                                                               |
| Sandbox (macOS)         | Seatbelt profiles (`sandbox-exec`)                       | —       | 🔬 Same approach Codex and Claude Code use; verify on macOS 26                                               |
| OTLP receiver           | `opentelemetry-proto` + `axum`                           | —       | Ingest agents' OTel (observe tier)                                                                           |
| Logging                 | `tracing` + `tracing-subscriber`                         | latest  | JSON logs, rotated                                                                                           |
| Errors                  | `thiserror` (libs) / `anyhow` (bins)                     | latest  |                                                                                                              |

## Desktop UI: `apps/desktop`

| Concern                 | Package                                                                            | Version    | Why                                                 |
| ----------------------- | ---------------------------------------------------------------------------------- | ---------- | --------------------------------------------------- |
| Shell                   | **Tauri 2** (`@tauri-apps/cli`, `@tauri-apps/api`)                                 | 2.12       | System WebView, small RSS. Capabilities locked down |
| UI                      | **React 19** + **TypeScript**                                                      | 19.3 / 7.0 |                                                     |
| Build                   | **Vite**                                                                           | 8.4        |                                                     |
| State                   | **Zustand** (external store, narrow selectors)                                     | 5.1        | Fits batched streaming (`react-realtime-ui` skill)  |
| Virtualization          | `@tanstack/react-virtual`                                                          | 3.14       | Agent lists, timelines                              |
| Terminal                | `@xterm/xterm` + `addon-fit`, `addon-webgl` (focused pane only), `addon-serialize` | 6.0        | Mounted only while visible                          |
| Layout                  | `react-resizable-panels`                                                           | 4.25       |                                                     |
| Editor / diffs          | CodeMirror 6 (`@codemirror/*`, `@codemirror/merge`)                                | latest     | Phase 12; diffs earlier                             |
| Styling                 | **Tailwind CSS v4** + Radix primitives (shadcn/ui pattern)                         | 4.3        | Copy-in components, no heavy kit                    |
| Command bar             | `cmdk`                                                                             | 1.1        | ⌘K                                                  |
| Icons                   | `lucide-react`                                                                     | latest     | Tree-shaken                                         |
| Markdown (agent output) | `react-markdown` + **`rehype-sanitize`**                                           | latest     | XSS guard (threat T9)                               |
| Validation              | `zod`                                                                              | latest     | At untrusted boundaries only                        |

## Mobile: `apps/mobile`

| Concern            | Package                                                        | Version              |
| ------------------ | -------------------------------------------------------------- | -------------------- |
| Framework          | **Expo** (SDK 58) + React Native + TypeScript                  | 58.1                 |
| Navigation         | Expo Router                                                    | bundled with the SDK |
| Data               | `@supabase/supabase-js` + TanStack Query; Zustand for UI state | 2.119                |
| Lists              | `@shopify/flash-list`                                          | 2.3                  |
| Push               | `expo-notifications` (Expo Push → APNs/FCM)                    | SDK                  |
| Secure storage     | `expo-secure-store`                                            | SDK                  |
| Biometric approve  | `expo-local-authentication`                                    | SDK                  |
| QR pairing         | `expo-camera`                                                  | SDK                  |
| Voice task capture | OS dictation first; on-device speech later                     | —                    |

## Cloud

| Piece                | Choice                                                                           | Why                                                                                                                |
| -------------------- | -------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Auth, DB, realtime   | **Supabase** (Postgres + Auth with MFA + Realtime + RLS)                         | Mobile uses it directly; RLS enforces per-user isolation                                                           |
| Relay service        | **`rook-relay`**: Rust, `axum` 0.8 + `tokio-tungstenite` + `rmcp`, on **Fly.io** | Long-lived WSS to daemons, which serverless can't hold; hosts the remote MCP endpoint; same language as the daemon |
| DB access from relay | `sqlx` (Postgres)                                                                | Validates Supabase JWTs, writes snapshots/commands                                                                 |
| Push sender          | Supabase Edge Function → Expo Push API                                           |                                                                                                                    |
| Remote MCP auth      | OAuth 2.1 per the MCP authorization spec                                         | 🔬 Decide between Supabase Auth as the authorization server and a dedicated one                                    |

## Agent integrations (adapters)

| Agent         | Interface                                                                                                                                  | Tier | Status                         |
| ------------- | ------------------------------------------------------------------------------------------------------------------------------------------ | ---- | ------------------------------ |
| Claude Code   | `claude -p "…" --output-format stream-json --verbose --strict-mcp-config --mcp-config …`; plan windows via `rate_limit_event`              | 1    | ✅ (spike)                     |
| Codex         | `codex exec --json --sandbox …` + session log (`rate_limits`)                                                                              | 1    | ✅ (spike)                     |
| Cursor        | `agent -p --output-format stream-json --trust --mode plan` (CLI command `agent`)                                                           | 1    | ✅ (spike)                     |
| Gemini CLI    | `--acp` / `-o stream-json`; **personal accounts no longer supported → use Antigravity**                                                    | 1    | ⚠️ API-key/Vertex only         |
| Junie         | `--output-format=json-stream` / `--acp`, isolated locations                                                                                | —    | ⏸️ omitted for now             |
| Grok Build    | `grok agent stdio` (ACP: permission requests + `_x.ai` subagent/usage events) or `grok -p --output-format streaming-json --no-auto-update` | 1    | ✅ (spike)                     |
| Antigravity   | **`agy -p --output-format stream-json --mode plan`** / `agy acp` (real CLI)                                                                | 1    | ✅ (spike)                     |
| Local models  | **Ollama** + Codex `--oss` (isolated `CODEX_HOME`) or opencode `run --format json`; coder model, `num_ctx` ≥ 16k                           | 1    | ✅ plumbing / ⚠️ model quality |
| Any other CLI | Generic PTY adapter                                                                                                                        | 2    | —                              |

**ACP verdict (spikes):** native stream adapters for Claude Code and Codex, plus one generic ACP client
adapter for Grok Build, Antigravity, Gemini and future agents (Junie omitted for now). See `docs/spikes/ADAPTER_MATRIX.md`.

**Every agent runs with an isolated Rook profile** (MCP servers, hooks, skills, settings). The spikes showed
agents using the user's global MCP servers (writes into the user's memory store), hooks and skills
(57k–79k tokens for a one-line read).

## Context layer

| Piece                  | Choice                                                                                                   | Notes                                                                                                 |
| ---------------------- | -------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| Code navigation        | **Own** tree-sitter repo map + ripgrep in `rook-context`; language servers on demand, stopped when idle  | Serena **rejected**: GPL-3.0, host Python REPL tool, 445 MB idle (see `docs/spikes/context-tools.md`) |
| Library docs MCP       | **Context7** via its remote HTTP endpoint (0 MB local); pin `@upstash/context7-mcp@4.7.3` if run locally | ✅ MIT; opt-in per project; never send code in queries                                                |
| Repo map               | Our own (`rook-context`, tree-sitter)                                                                    |                                                                                                       |
| Semantic index (later) | `sqlite-vec` + small local embedding model through Ollama                                                | Only if needed                                                                                        |

## Testing & quality

| Layer             | Tools                                                                                                                                                                  |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Rust              | `cargo-nextest`, **`insta`** 1.49 (snapshot tests of adapter parsing against recorded agent JSON streams), `proptest` for parsers, `clippy` (deny warnings), `rustfmt` |
| TS                | **Biome** 2.6 (lint + format), **Vitest** 5.1 + Testing Library                                                                                                        |
| Desktop E2E       | Playwright against the web build with mocked IPC; `tauri-driver` on Linux CI                                                                                           |
| Mobile E2E        | Maestro                                                                                                                                                                |
| Performance       | `criterion` microbenchmarks + our RSS / frame-time harness (`just bench`), with CI budgets from `COMMAND_CENTER.md`                                                    |
| Security fixtures | Prompt-injection fixture repo run against the runner in CI                                                                                                             |

## Security tooling (see `SECURITY.md`)

`cargo-deny` + `cargo-audit`, **OSV-Scanner**, Dependabot, **Semgrep** + CodeQL, **gitleaks**,
**zizmor** (GitHub Actions hardening), `syft` (SBOM), Tauri updater signing, macOS notarization.

## CI/CD

- GitHub Actions: matrix of macOS / Linux (Windows later). Jobs: fmt+lint, test, bench budgets,
  security scans, build.
- Releases: Tauri bundler (signed, notarized) + Tauri updater; EAS Build/Submit for mobile; Fly
  deploy for the relay; Supabase migrations through the CLI.

## Claude Code skills for building this repo

| Skill                                                                          | Use when                                                                                  |
| ------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------- |
| `sdd-*` (explore → propose → spec → design → tasks → apply → verify → archive) | Every phase / change                                                                      |
| `react-realtime-ui`                                                            | Wiring the event stream into React                                                        |
| `browser-automation`                                                           | Checking the UI renders (web build)                                                       |
| `agent-suite-setup`                                                            | Creating `AGENTS.md`, routing and MCP parity, since several agents will work on this repo |
| `claude-api`                                                                   | Anything touching the Claude API/SDK (Claude Code adapter, model choice)                  |
| `security-review`, `code-review`                                               | Every phase's pull requests                                                               |
| `dataviz`                                                                      | Usage/cost/RSS charts on the board                                                        |

**Project skills to write** (in `.claude/skills/`, mirrored for the other agents):

- `rook-adapter`: how to add an agent adapter (record fixtures → snapshot tests → tier mapping)
- `rook-perf`: memory-budget rules and how to run `just bench`
- `rook-security`: threat-model checklist (T1–T11) for any change touching policy, sync, MCP or adapters

## Rejected alternatives (and why)

- **Electron**: bundles Chromium, so 3–5× the memory.
- **Bundling Node or Python in the daemon**: extra memory; external tools run as children only when needed.
- **sqlx in the daemon**: async overhead with no benefit for a local single-writer SQLite.
- **Redux / heavy UI kits**: more re-render and bundle cost than Zustand + Radix.
- **Serverless-only cloud**: can't hold the daemon's long-lived WebSocket.
- **Tauri mobile instead of Expo**: younger ecosystem for push, camera and biometrics.
