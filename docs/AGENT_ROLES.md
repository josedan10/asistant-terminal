# Agent Roles & Subscription Routing

Rook's workflow splits every task across five roles. Each role is played by an agent from one of the
user's **cloud subscriptions**, with ordered fallbacks for when a plan window runs out.

- Source of truth: [`config/agent-roles.json`](../config/agent-roles.json).
- Validated in CI by `just audit` → `agent-roles` (`tools/checks/src/agent-roles.ts`).
- `resolveRoles()` in that file is the **reference behaviour** that `rookd`'s orchestrator implements in
  Phase 6; its tests are the spec.

## Roles

| Role         | Responsibility                                                                                  |
| ------------ | ----------------------------------------------------------------------------------------------- |
| Orchestrator | Supervises and delegates. Routes task ids and short summaries, never full transcripts.          |
| Planner      | Researches; analyzes cost, efficiency and goals of each task.                                   |
| Coder        | Writes the code. Follows the planner's suggestions but **has the last word** on implementation. |
| Tester       | Plans test cases, writes and runs tests, checks that everything works.                          |
| Reviewer     | Reviews for security vulnerabilities, coding practices, optimization and performance.           |

## What each stage is told

`rookd` gives every stage the same block before the goal: the four roles above with their standing jobs
(the planner researches and does not edit; the coder implements and has the last word; the tester runs and
adds tests and never changes behaviour to make one pass; the reviewer reviews and does not edit). Under it
the stage reads its own files, goal and responsibilities:

| Role     | Files it may touch                                     | Goal                                         |
| -------- | ------------------------------------------------------ | -------------------------------------------- |
| Planner  | none (read-only)                                       | a plan the coder can follow                  |
| Coder    | the files the plan or its task names, plus their tests | the goal done, every review comment answered |
| Reviewer | none (read-only)                                       | no open comment left                         |
| Tester   | test files only                                        | the change covered by passing tests          |

**Review loop.** The reviewer ends its reply with `VERDICT: APPROVED` or `VERDICT: COMMENTS`. On comments
the work goes back to the same agents in order: the coder fixes, the tester updates the tests, the
reviewer reviews again. This repeats until no comment is open; after 3 revisions the team fails instead of
looping. The prompt text lives in `crates/rookd/src/teams.rs`; `just audit` checks only who may play a role.

## Subscriptions

| Subscription         | Agent         | Plan window visible to Rook | Strength                                  |
| -------------------- | ------------- | --------------------------- | ----------------------------------------- |
| Claude               | `claude`      | yes (5h + weekly)           | Best reasoning and code; scarcest quota   |
| ChatGPT Plus         | `codex`       | yes (5h + weekly)           | Code and tests; most headroom             |
| SuperGrok            | `grok`        | no (Rook counts tokens)     | Fast and cheap (`build-fast`), web search |
| Cursor               | `cursor`      | no (request-based)          | Multi-model spare capacity                |
| Google (Antigravity) | `antigravity` | no                          | Large context for reading docs            |

**Local models (Ollama) never take a workflow role.** They are reserved for local RAG (indexing and
embeddings). The check rejects `local` and `generic` in any profile.

## Rules

1. **Switch at 85%.** A candidate is skipped once any of its plan windows reaches
   `switchAtUtilization` (0.85), so a running task can still finish on it.
2. **Cross-vendor review.** The reviewer never comes from the same vendor as the coder that was picked.
   The check also guarantees every profile can satisfy this with a fallback left over.
3. **Every role has a fallback.** At least `parallel + 1` untagged candidates per role.
4. **Tagged candidates** (`forTags`) are eligible only for tasks with that tag, e.g. Opus for `hard`
   coding tasks, Sonnet for `security` reviews in `save-claude`.
5. **Exhausted roles** (every candidate out) are reported, and the task is deferred (Phase 6).

## Profiles

Selection order: explicit profile → first matching `autoSwitch` rule → `defaultProfile`.

| Trigger                    | Profile       |
| -------------------------- | ------------- |
| default                    | `balanced`    |
| task tagged `critical`     | `quality`     |
| Claude weekly window ≥ 70% | `save-claude` |

### `balanced` (default)

| Role         | Primary                                       | Fallbacks                   |
| ------------ | --------------------------------------------- | --------------------------- |
| Orchestrator | Claude Haiku 5.5                              | Grok `grok-4.7-build-fast`  |
| Planner      | Grok `grok-4.7-build-fast`                    | Antigravity                 |
| Coder        | Claude Sonnet 5.5 (Opus 5.5 for `hard` tasks) | Codex                       |
| Tester       | Codex                                         | Cursor `agent`              |
| Reviewer     | Codex (or Claude Sonnet 5.5 when Codex coded) | Grok `grok-4.7`, low effort |

### `quality` (tasks tagged `critical`)

| Role         | Primary                                      | Fallbacks                         |
| ------------ | -------------------------------------------- | --------------------------------- |
| Orchestrator | Claude Sonnet 5.5                            | Claude Haiku 5.5                  |
| Planner      | Claude Opus 5.5                              | Grok `grok-4.7`                   |
| Coder        | Claude Opus 5.5                              | Codex                             |
| Tester       | Codex                                        | Claude Sonnet 5.5                 |
| Reviewer     | **Two in parallel**: Codex + Grok `grok-4.7` | Cursor `agent`, Claude Sonnet 5.5 |

### `save-claude` (Claude weekly ≥ 70%)

| Role         | Primary                     | Fallbacks                                                     |
| ------------ | --------------------------- | ------------------------------------------------------------- |
| Orchestrator | Grok `grok-4.7-build-fast`  | Cursor `agent`                                                |
| Planner      | Antigravity                 | Grok `grok-4.7-build-fast`                                    |
| Coder        | Codex                       | Cursor `agent`                                                |
| Tester       | Cursor `agent`              | Codex                                                         |
| Reviewer     | Grok `grok-4.7`, low effort | Claude Sonnet 5.5 for `security` tasks, else Claude Haiku 5.5 |

## Iterating

Profiles are data: edit `config/agent-roles.json`, run `just audit` (or the `agent-roles` check), and
the validator tells you if a change breaks a rule. Add profiles freely; `defaultProfile` stays
`balanced` unless deliberately changed.

## Rook's implementation

`rookd` routes with `crates/rookd/src/routing.rs`, a port of `resolveRoles()` that also reports
why each skipped candidate was not used. Three additions to the rules above:

- **Runnable agents only.** A candidate without a structured adapter (`claude`, `codex`, `grok`
  today) is skipped with "no structured adapter for cursor yet".
- **Complexity.** A task with complexity `high` gets the `hard` tag; `low` and `standard` change nothing.
- **Your own profiles.** A file at `$ROOK_HOME/agent-roles.json` replaces the shipped profiles. It is
  checked against the same rules on every use, and a file that does not pass is an error, not a
  silent fallback. `teams.plan` shows the routing a task would get before anything starts.

Capacity comes from the Claude and Codex plan windows the store keeps. Grok and the other agents
expose none, so they are never switched away by a window.

## Open items

- Plan windows for Grok, Cursor and Antigravity aren't exposed; Phase 2+ adapters count tokens per role
  and day and the orchestrator applies a per-agent daily budget instead.
- Junie is omitted for now: the check rejects it in any profile (spike notes kept in `spikes/junie.md`).
