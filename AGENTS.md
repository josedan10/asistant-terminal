# AGENTS.md

Rook: a Rust daemon (`rookd`) plus a Tauri 2 desktop shell that supervises coding agents. Architecture and
plans live in `docs/` (start with `docs/COMMAND_CENTER.md` and `docs/ROADMAP.md`). This repository is public.

## Commands

- `just test`: Rust (nextest) and TS (vitest) tests.
- `just lint`: rustfmt, clippy `-D warnings`, biome and typecheck. Must be clean.
- `just audit`: repo policy checks (Tauri hardening, workflows, exact versions, spikes, agent roles).
- `just gen`: regenerate TS protocol types after changing `crates/rook-protocol`. Never edit `src/generated` by hand.

## Rules

- Every code change ships with tests.
- Dependencies are pinned exactly: npm `x.y.z`, Cargo `=x.y.z`, GitHub Actions by full commit SHA.
- Never commit secrets or personal data. Fixtures must be sanitized (`just sanitize`).
- Never run agents with `--yolo`, `--always-approve`, `--dangerously-skip-permissions` or Cursor `--force`.

## Code Review Rules

Review only the lines this pull request adds or changes. Don't comment on unchanged code.

### Security

- Flag secrets, tokens or personal data (paths, usernames, emails) in code, fixtures or logs.
- Flag untrusted input reaching a shell, file path, SQL, IPC command or agent prompt without
  validation, and any GitHub workflow step that runs an AI agent with access to a GitHub token or
  `persist-credentials` left on.
- Flag widened Tauri capabilities, CSP or IPC surface, and any Rust `unsafe` without a justification.

### Correctness and dependencies

- Flag behavior changes without a test that covers them.
- Flag dependency versions that aren't pinned exactly and Actions not pinned to a full commit SHA.
