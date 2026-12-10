# Roadmap

Priority: **supervise → operate → work remotely → keep it light**. Security and lean context run through every phase.
See `docs/COMMAND_CENTER.md` (desktop), `docs/REMOTE_AND_MOBILE.md` (sync, mobile, backlog), `docs/CONTEXT_OPTIMIZATION.md`, `docs/MCP_GATEWAY.md`, `docs/SECURITY.md`, `docs/USAGE_MONITORING.md` and `docs/TECH_STACK.md`.
Each phase ends with something usable and the memory benchmark passing.

## Phase 0 – Foundation & integration spikes

- Monorepo per `TECH_STACK.md`; toolchain: rustup (Rust stable), Node 26 LTS, pnpm, just, lefthook
- Scaffold Tauri 2 + React + TS + Vite (see `TAURI_SETUP.md`)
- Memory/perf benchmark harness (RSS, frame time) in CI from day one
- **Spikes (time-boxed, a written note for each):** for Claude Code, Codex, Cursor CLI, Gemini CLI,
  Junie, Antigravity and Ollama, document the headless/JSON mode, subagent visibility, approval
  handling, usage reporting and pinned version. Decide each agent's adapter tier.
- Security baseline: CI scanners (OSV-Scanner, cargo-deny, Semgrep, gitleaks), Dependabot, Tauri hardening defaults, threat model v1
- Spikes also fill in the usage capability matrix (tokens, cost, plan-window %/reset per agent)
- Spikes also cover the context tools (Serena, Context7): maintenance, license, memory use, per-session MCP config
- Exit: empty app under the idle memory budget; adapter matrix filled in; security CI green

- Measured idle memory (2026-11-28): macOS ~71 MB; Linux ~200 MB on CI (WebKitGTK). Linux CI gate set to a 220 MB baseline, raised to a 300 MB ceiling on 2026-12-03 after idle drifted to ~220 MB; target stays 120 MB.

## Phase 1 – Core daemon (`rookd`, Rust)

- Runs as a background service (launchd/systemd); the desktop UI connects over local IPC
- Session Manager + state machine; PTY host with ring buffers (portable-pty)
- Normalized `AgentEvent` bus; SQLite store (WAL); process-tree resource monitor
- Usage tables + incremental rollups; versioned price table
- Keeps the computer awake while agents run
- Generic PTY adapter (tier 2), so any CLI can run supervised
- Clean agent environment (allowlisted env vars) + policy engine skeleton
- **Isolated agent profiles** (MCP, hooks, skills, settings per agent), with a test that no user-global server is reachable (spike finding)
- Exit: sessions survive closing the UI; events persist; budget holds
- Progress: **1A done**: `rookd run|status|stop`, single-instance lock, Unix-socket JSON-RPC (hello handshake,
  same-uid peers, 1 MiB frames), SQLite store (WAL, migrations, writer thread), event bus. Idle RSS **3.0 MB** (macOS).
  **1B done**: sessions in a PTY (ring-buffered scrollback, attach/detach, input), state machine, stop escalation
  SIGINT → SIGTERM → SIGKILL over the whole process tree (no orphans), clean env, policy skeleton (`policy.json`),
  per-tree RSS/CPU sampling, keep-awake. Idle RSS 8.9 MB / 2.4 MB footprint; +~0.3 MB per idle session (macOS).
  IPC reference: [RPC.md](RPC.md).
  **1C-a done**: usage rows with incremental rollups per session/task/UTC day and a versioned price table
  (reported vs estimated cost kept apart), isolated agent profiles for Claude Code and `codex exec` (tested with
  a negative control), and `rookd service install|uninstall [--dry-run]` (launchd / systemd user unit).
  **1C-b done**: the desktop app is a read-only IPC client (daemon online/offline, sessions with live memory and
  isolation) through the new `rook-client` crate, and `rookd-bench` gates rookd memory in CI (`bench/rookd.toml`:
  15 MB idle, 2 MB per idle session; measured 7.6 MB and +0.31 MB on macOS).
- Phase 2 progress: **2A done**: structured sessions on pipes with the Claude Code adapter (tool calls, permission
  denials, subagent tree as child sessions, plan windows, usage and reported cost from the final `modelUsage`),
  plan snapshots stored (`usage.plans`), and stop signals reaching the whole process group.
  **2B done**: Codex adapter (`codex exec --json`, read-only or workspace-write sandbox) with the session log read
  for the model, plan windows and the usage of cancelled turns.
  **2C done**: generic ACP client (Grok as reference: subagent tree, reported cost) and the approvals inbox
  (`approvals.list` / `approvals.resolve`, policy tool rules, timeout and session end deny).
  **2D done**: Context Broker v1: the shared ignore list (`.gitignore` + `.rookignore` + secret defaults), the
  `rook-context` MCP server (`repo_map` with tree-sitter, `search` with ripgrep's engine, `read_file`), given to every
  isolated Claude Code, `codex exec` and ACP session, and Context7 for projects opted in through the policy.

## Phase 2 – First structured adapters

- Claude Code adapter (structured output + hooks for subagents)
- Codex adapter
- Usage events (tokens, cache, cost, plan info where exposed) + log-parser fallback
- Generic ACP client adapter (Grok Build as reference; Antigravity, Gemini API-key accounts; Junie omitted for now)
- Context Broker v1: shared ignore lists, rook code-nav MCP (tree-sitter + ripgrep), Context7 per adapter
- Exit: both report tool calls, subagents and usage in the normalized model

## Phase 3 – Mission Control UI (desktop MVP: use it daily from here)

Progress: **3A done**: the live board in rookd (`board.subscribe` snapshot + coalesced deltas, `events.page`), and
`rook-client` reads notifications on a subscribed connection.
**3B done**: the desktop runs on the live board (no more polling): a backend watcher relays `board.subscribe` through
a Tauri Channel and reconnects with backoff; a frame-batched store; a virtualized board grouped by project with agent
cards (state, step, time, tokens, reported/estimated cost, memory, approvals) and the subagent tree; a plans panel
(gauges, reset countdowns, source badges).
**3C done**: session detail from any card or subagent: a timeline paged from `events.page` (live while running) and the
raw terminal (xterm.js loaded on demand, mounted only while shown, WebGL only when focused, keystrokes for PTY
sessions, read-only for structured ones).
**3D done**: the exit gate. `rook-bench --rookd` runs the app against a private rookd with 10 streaming sessions and
the first terminal open, gates the loaded total against `loaded_mb` (`bench/budgets.toml`; enforced on Linux CI,
report-only on macOS), and reports per-session memory and the app's frame-time p50/p95 (target < 16 ms, report-only:
frame pacing on a headless CI display is not representative). Measured on macOS (release app, 2026-12-01): 190 MB
loaded, +12.4 MB per session, frame p95 18 ms (one 60 Hz vsync interval).

- Board of agent cards (with live tokens/cost), agent → subagent tree, session timeline
- Plans panel: plan-window gauges with reset countdown and source badges
- Terminal attach/detach (mounted only while visible); batched streaming; virtualized lists
- Exit: 10 concurrent sessions visible and smooth; memory targets met

## Phase 4 – Operate & supervise (desktop)

Progress: **4A done**: the approvals inbox. Permission requests waiting on the user appear above the board with the
agent, tool, action, risk and a countdown to the automatic denial; Allow, Deny, or "Always allow <tool>", which adds an
exact-name rule to `policy.json` (user-only `policy.allow`, atomic 0600 write, applied to running sessions at once).
Requests an agent can't be allowed to continue can only be denied.
**4B done**: session controls in the detail view: Stop (graceful), Kill (asks twice; skips the grace steps) and Restart
(a new session from how the ended one started; available for sessions this daemon ran, since the start request, which
may carry env values, is never written to disk). Replying to a structured session was deferred (those agents run one turn per process). **Conversations (2026-12-06)**:
Sessions started from the launcher (Claude Code, Codex and Grok) now wait in `waiting_input` after each turn and take a reply from the
session detail (`sessions.reply`, on the same session: Claude Code and Codex resume the agent's own conversation in a new process, Grok takes another prompt on its open connection). PTY sessions already take input in the terminal tab.
**Assisted mode (2026-12-06)**: a launch can be Assisted (or a waiting conversation switched to it from the session detail): the Terminal tab becomes the person's own shell in the session's folder, on its own scrollback and input and on this computer only, and the agent only reads, explains and suggests (shell and write tools denied in code for Claude Code, Codex and Grok). A selection from the terminal reaches the agent through the existing share path (`sessions.setAssisted`, `assisted` on `sessions.start` and on the card).
**4C done**: the launcher. "New session" starts Claude Code, Codex or Grok in a project directory, by default in its
own git worktree (`<ROOK_HOME>/worktrees/<id>` on a `rook/<id>` branch, made by rookd with a scrubbed `git`, hooks off).
A failed start removes the worktree it just made; removing one later refuses uncommitted changes without an explicit
discard, and keeps the branch unless it is fully merged. The user's own checkout is never changed.
**4D done**: ⌘K / Ctrl+K opens a command bar (open or stop a session, new session, review the next approval, show the
board), and opt-in OS notifications (approval waiting, session finished, session failed) fire only while Rook is in
the background, with text limited to the agent and task. The notification plugin is the only new Tauri permission
(three notification entries, recorded in the allowlist and SECURITY.md). Loaded memory is unchanged with all of Phase 4
(macOS 190 MB, +12.3 MB per session), so the Linux loaded budget is now the 250 MB target. Not done: clicking a
notification does not focus a session (the desktop plugin has no click event), and the bar's "review approvals"
moves focus to the inbox instead of approving blindly.
**Directory status:** each project group on the board (and the open session) shows the directory, the branch, how many files changed, an open pull request when `gh` reports one, the related session tasks, and who is working (the local user and the live agents).

- Approvals inbox enforced by the policy engine (not the model); command allowlists; reply/send input, stop/kill/restart
- New-session launcher with a git worktree per agent
- ⌘K command bar, OS notifications
- Exit: a full day of agent work runs without dropping to another terminal

## Phase 5 – Accounts & sync service

Progress: **5A done**: the sync wire protocol (v1, minimized cards, a fixed five-command allowlist, strict
decoding) and a real `rook-relay`: ES256 token verification with MFA, device tokens stored as hashes, per-user
isolation, cached snapshots and presence, rate and connection limits, and a binary. See `docs/SYNC.md`. The
daemon client, remote commands, Supabase schema and the viewers follow in 5B to 5F.
**5B done**: the daemon's sync client. `sync.enable/disable/status`; the device token only in the OS keychain
(refused when there is none); a minimized board sent over `wss://` with at most one update per session per second;
reconnects with backoff and a fresh snapshot, so nothing is replayed; off by default and free when off.
**5C done**: remote commands. A viewer can approve, deny, stop, kill or stop everything, through the same
approvals and stop code as a person (a request with no one-time allow can only be denied), re-validated on the
computer, rate limited to ten a minute per user (the kill switch exempt), and every attempt, refused ones
included, written to the audit log (`sync.audit`). Viewers also see what is waiting for them (tool and
action, clipped). Starting sessions and policy changes are not remote commands.
**5D (schema) done**: the Supabase schema with row level security on every table, secrets in tables no client
can read, pairing (one-time code, five minutes, one use, hash only), revocation, and 114 assertions run against a
real Postgres in Docker (`just db-test`, a CI job), mutation-checked.
**5E done**: the relay's Postgres store and the pairing endpoint. With `--database-url` the relay connects as the
service role (`crates/rook-relay/src/pg.rs`) and a new computer pairs on the existing WebSocket: one `pair` frame
on `/ws`, one `paired` frame (device id and `rkd_` token), then the relay closes. The code is `rkp_` plus 64 hex,
five minutes, one use, and only its sha256 is stored. The token is returned once and only its sha256 is kept.
Unknown, used, and expired codes all close 4401. Five attempts per client address, then one a minute (4429).
Redeem goes through `redeem_pairing`, which `anon` and `authenticated` cannot execute. A devices file still
cannot pair (4403). Checked by `cargo test -p rook-relay --test ws`, `just relay-db-test`, and `just db-test`.

- Sync backend (managed, e.g. Supabase): OAuth + MFA, device registry, QR device pairing
- Daemon sync client: outbound WSS, throttled session snapshots, offline buffer and replay
- Commands channel (approve/deny/reply/stop) with an audit log
- Project registry (which projects a computer allows remote tasks for)
- ASVS L2 controls, RLS tests, rate limiting
- Exit: a second client can see live snapshots and send commands securely

## Assisted mode

The user is the developer. The agent is the assistant. The assistant can shorten a step: explain a failure, name the next command, point at a file, sketch a change. The user runs the code, changes directory, writes the code, and fixes the bug, and keeps doing that work for the whole session. After each suggestion the assistant stops, so the user has to read the result and decide what happens next.

This ships on the desktop session the user already launches, ahead of the Phase 6 backlog. The Phase 6 levels `supervised`, `auto_safe`, and `full` stay the levels for a task the runner carries out while the user is away. Assisted mode is chosen per session.

- **The user has the turn.** Shell, directory changes, and file writes are the user's actions. The assistant shows a command or a sketch and waits. The user runs it, edits it, or writes the change themselves.
- **Stay in the work.** The session keeps the project directory, the terminal, and the files with the user. The user can run, change directory, and edit in that directory while the assistant is attached.
- **Think at each step.** The assistant asks what the output means, or what the user will change, and waits for that answer, for a command the user ran, or for an edit the user made. The next suggestion follows from that.
- **What gets faster.** A repo lookup through the context broker, a short reading of a failure, the next command worth running, and a sketch of the change. The user writes the code and lands the fix.
- **Choose it on the session.** The launcher offers Assisted as a mode of a Claude Code, Codex, or Grok session. Turning it on mid-session gives the user the turn from then on.
- **Editor.** When the Phase 12 editor pane exists, Assisted mode is where the user writes in it.
- Exit: the user takes one failing command through to a fix they wrote. The assistant sped up the reading and the sketch. The user ran the code, changed directory, and made the edit.

## Phase 6 – Task backlog & autonomous runner

- Task model + backlog in the cloud; leases with heartbeat
- Task Runner in `rookd`: claim → worktree/branch → dispatch by role profile (`AGENT_ROLES.md`) → monitor → push branch / open PR → `review`
- Autonomy levels (`supervised` / `auto_safe` / `full`), budgets (USD, tokens, time), timeouts, global kill switch. These levels stay on backlog tasks. Assisted mode is stored on the session.
- Token usage rolled up per task (all sessions + subagents); usage alerts; defer tasks when an agent's plan window is ≥ 90%
- Context Packs per task (repo map + candidate files + decisions) and the rook MCP
- OS sandbox + network egress allowlist for unattended tasks; prompt-injection fixture suite in CI
- Security Watch layer 2 (AI advisory watch) runs as a recurring backlog task
- Backlog view on desktop
- Exit: tasks queued while away get done and wait in `review`, without anyone at the keyboard

## Phase 7 – Mobile app (Expo / React Native)

- Login + pairing, Home (computers, "needs you", kill switch), Backlog (add/reorder/voice), Active, Approvals, Review, Task detail
- Plans panel + per-task usage
- Push notifications: needs approval, failed, ready for review, plan near limit
- OWASP MASVS review
- Exit: a full day managed from the phone only

## Phase 8 – External MCP gateway (ChatGPT, Claude & other assistants)

- Local MCP server in `rookd` (stdio/localhost): projects, outline, code search/read (opt-in, redacted), tasks, decisions
- Remote MCP endpoint on the sync service with OAuth 2.1, per-client scopes, revocation, rate limits, audit log
- `create_task` lands as needing confirmation; no approvals, shell or autonomy changes over MCP
- Exit: from a Claude or ChatGPT chat, browse a project and queue a task that your computer runs after one-tap confirmation

## Phase 9 – More agents

- Cursor CLI, Gemini CLI, Junie, local models (Ollama / llama.cpp via an open harness)
- Observe-only adapter (logs/OTel/hooks) for IDE-bound agents such as Antigravity and for sessions started outside the app
- MCP allowlist/pinning and context injection for each new adapter
- Exit: every agent in the matrix shows up on the board and is selectable for backlog tasks at its tier

## Phase 10 – Orchestrator

Progress: **10A done** (backend): role routing per task (profiles from `config/agent-roles.json` or `$ROOK_HOME/agent-roles.json`, complexity → `hard`, plan-window switch at 85%, skip reasons) and teams: a goal runs planner → coder → tester → reviewer on the routed agents in one worktree, over `teams.*` RPC. Desktop panel and durable team state are not done.

- Review loop: every stage is told the roles and its own files, goal and duties before it starts; reviewer comments send the work back to the same agents (coder, tester, reviewer) until none is open
- Leaner teams: the orchestrator picks the smallest set of roles; a plan it cannot make runs the coder alone instead of every stage; the planner's files, change and check reach the coder whole, and each reviewer is capped on its own
- Planner trims the round: its `NEXT:` line drops the later steps its research shows have nothing to do (a docs-only goal runs no tester or reviewer); a message mid-run puts a coder before a tester and reviewer still to come; the desktop shows a team as one conversation, with the message to the orchestrator under it
- Team setup and continuity: choose the folder and each role's agent and model when starting a team (remembered for the next one, kept across rounds); a message mid-run refines the flow, keeping the goal, the finished work and the pending steps
- Break one goal into subtasks across agents (rules first, model-assisted later); writes child tasks into the backlog
- Routing by task type, cost, remaining plan capacity and agent availability; user override always available
- Cross-agent progress roll-up on board and mobile

## Phase 11 – Instruction improver + Decision & Amendment Memory

- Free/local model improves rough instructions (including ones from the phone) before dispatch
- Human-in-the-loop review step (desktop or mobile)
- Capture amendments and decisions (user-confirmed only, against memory poisoning); feed them into Context Packs; sync via the service
- Context-efficiency metrics (tokens per task, cache hits) on the board drive tuning

## Phase 12 – Polish

- Editor pane (CodeMirror 6), drag & drop, highlight-to-context, theming
- **Git history** (read-only, in the desktop app; `gix` for reads, the `git` CLI only where a worktree or push already needs it). A history explorer, not a second git client: Rook does not commit, rebase, or push from this view. Worktree creation and pushes stay with the launcher and the Phase 6 runner.
  - **Graph.** The commit graph for the project checkout and for each Rook worktree, including the `rook/<id>` branches sessions already use. Select a commit and see the files it changed.
  - **Search.** Find a change by message, author, path, or text in the diff, across those refs.
  - **File history.** The commits that touched one file, and the diff of each revision.
- Pull requests stay a later slice of the same git UI (list and open). The runner already pushes the branch.
- Exit: from a project you can find a change, see where it sits on the graph, and read that file's history without leaving Rook

## Later

- **Linux memory work (120 MB target):** have the app itself disable the DMA-BUF renderer when appropriate, tune the WebKitGTK cache model and hardware-acceleration policy, then lower the `bench/budgets.toml` Linux baseline step by step

- End-to-end encryption of synced content
- Multiple worker computers with capability-based task routing
- Optional **local-only** semantic code index (no cloud RAG; `RAG_MODULE.md`), embeddings for memory retrieval
- Container sandbox option for agents
- Cost budgets and alerts per project
