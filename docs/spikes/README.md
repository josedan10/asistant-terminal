# Phase 0 spikes: findings that change the design

Reports: [claude](claude.md) · [codex](codex.md) · [cursor](cursor.md) · [gemini](gemini.md) ·
[junie](junie.md) · [grok](grok.md) · [local](local.md) · [antigravity](antigravity.md) · [context tools](context-tools.md) ·
[matrix](ADAPTER_MATRIX.md). Fixtures: `crates/rook-adapters/fixtures/`. All docs are checked by `spike-lint`.

## Cross-cutting findings

1. **Agents inherit the user's global config, so Rook must launch every agent with an isolated profile.**
   - Codex called the user's global `engram` MCP server and **wrote into the user's memory store**.
   - Claude ran the user's hooks.
   - Junie ran extension hooks even with its "default locations" switched off.
   - Global skills cost **57k–79k input tokens** for a one-line read. An isolated Codex home cut that by **95%**.
   - This becomes a Phase 1/2 requirement: a per-agent **Rook profile** (MCP, hooks, skills, settings) and a CI test
     that no user-global server is reachable.
2. **Headless defaults differ, and two are unsafe.** Claude denies edits, and Codex's read-only sandbox blocks them, but
   **Antigravity and Cursor edited files without asking in their default modes** (Cursor also ran a shell write). Rook always passes an explicit
   restricted mode, and its policy engine is authoritative (`SECURITY.md` T2).
3. **Usage accounting has traps.** Claude's `result.usage` is the last turn only (use `modelUsage`, which includes
   subagents). Codex loses a cancelled turn's usage from the stream (it's only in the session log). Antigravity
   keeps it. Accuracy against each agent's own records was 0% delta for Claude and Codex.
4. **Plan windows are available for the two main agents.** Claude reports them live (`rate_limit_event`); Codex has them in its
   session log. Others need estimates.
5. **Gemini CLI is deprecated for personal accounts.** Use Antigravity (`agy`), which has a full CLI, stream-json,
   subagent events and ACP.
6. **Errors aren't always in the stream.** Gemini prints nothing on stdout when it fails. Adapters must classify
   stderr and exit codes (55 = untrusted folder, 130 = SIGINT) into states such as blocked or plan-exhausted.
7. **Local models are viable plumbing but weak agents.** Use a coder model with ≥16k context for low-risk tasks.
8. **Context tools:** Serena is a no-go as an always-on MCP server (445 MB idle, host Python REPL, GPL) but a
   **conditional go as a daily / on-demand batch indexer** run by `rookd`: Rook repo full index 38 s / 1.3 GB peak /
   **0 MB resident after**; one file in 4 s. Results are exported to Rook's own index, and agents never see Serena.
   Default is still tree-sitter + ripgrep. Context7 is a go via its remote endpoint (0 MB local).
9. **Agent process memory:** 115–645 MB per headless session (Codex is the heaviest). Rook's own budget
   (~71 MB macOS / ~200 MB Linux) is small next to the agents, so concurrency limits must use measured RSS.
10. **Grok Build (`grok`) is the best ACP citizen.** Headless it safely auto-cancels tools that need permission; over
    ACP it asks Rook (`session/request_permission`) and streams the subagent tree and per-turn usage. It's the
    lightest agent (~170 MB). Grok **Bots** have no API, so they join as MCP gateway clients instead.
