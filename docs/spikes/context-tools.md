# Spike: Context tools

> Measured 2026-11-28 against the sample repo. Memory is the whole process tree's RSS, including language servers.

## Serena

- **Version:** `v2.1.0` (latest release 2026-10-19; actively maintained).
- **License:** the Serena application is **GPL-3.0-or-later**. Only the SolidLSP library is MIT.
- **Interface changed in v2:** the MCP server exposes `activate_project`, `initial_instructions` and **`serena_repl`**,
  which **executes arbitrary Python on the host** to reach all functionality (symbol search, editing, refactoring).
- **Startup:** language servers start **eagerly**. Idle tree: two TypeScript servers (114 MB each), node 57 MB,
  Python 108 MB, uv 53 MB.

### Batch indexing (measured, `serena project index` / `index-file`)

| Mode                                      | Time | Peak memory             | Resident after     |
| ----------------------------------------- | ---- | ----------------------- | ------------------ |
| MCP server (always on)                    | —    | 445 MB idle             | 445 MB             |
| Batch index, sample repo                  | 5 s  | 361 MB                  | 0 MB               |
| Batch index, Rook repo (73 Rust/TS files) | 38 s | 1325 MB (rust-analyzer) | 0 MB, cache 724 KB |
| Re-index one changed file                 | 4 s  | —                       | 0 MB               |

Batch mode needs a non-interactive `serena project create --language …` first (auto-detection prompts on a TTY),
and the language servers installed (`rustup component add rust-analyzer`). The cache is **Python pickle**,
which Rook must never load directly.

### Verdict

**No-go as an always-on MCP server** for agents: 445 MB idle, a host Python REPL tool (`serena_repl`) that a
prompt injection could abuse, and GPL. **Conditional go as an on-demand / scheduled batch indexer** run by `rookd`
(an idea from the user):

- **When:** a full `project index` nightly or once a day, when the machine is idle and on AC power (the peak is
  ~1.3 GB, so it is skipped if running agents leave too little headroom). An incremental `index-file` for files
  changed since the last run (git diff) runs at task start, debounced. Nothing stays resident (0 MB between runs).
- **Isolation:** agents never see Serena or its REPL. `rookd` runs a pinned, fixed export script through Serena's
  own Python API that writes symbols and references to Rook's SQLite index. Agents query it read-only through the
  rook MCP. Rook never unpickles anything.
- **License:** Serena is a separate, user-installed process (via `uvx`), never bundled or linked. GPL obligations
  apply to distribution; confirm with legal review before shipping. It's opt-in per project.
- **Default without Serena:** the tree-sitter repo map + ripgrep in `rook-context` (incremental, milliseconds,
  low memory) answers "where is X / outline of Y". Serena's index adds LSP-precise references and types when
  enabled.

## Context7

- **Version:** pin `@upstash/context7-mcp@4.7.3`, the newest release at least 7 days old (latest is 4.9.1, published 2026-11-27).
- **License:** MIT. The project is actively maintained.
- **Tools:** `resolve-library-id` and `query-docs`.
- **Privacy:** queries (library names and questions) go to Upstash. Never send code in them.

### Verdict

**Go, via the remote HTTP endpoint: 0 MB local.** Running it locally through `npx` measured **443 MB**, mostly
npm/npx overhead. If a local process is required, install the pinned package once and run it with `node` directly
(measure in Phase 2). Make it opt-in per project.
