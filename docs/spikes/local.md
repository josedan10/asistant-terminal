# Spike: Local models (Ollama)

> Captured 2026-11-28 with Ollama 0.40.19 and `llama3.1` 8B. Fixtures:
> `crates/rook-adapters/fixtures/local/` (Codex `--oss`, opencode).

## Invocation

```bash
# Codex harness (reuses the Codex adapter); isolated home keeps the prompt small
CODEX_HOME=<rook-profile> codex exec --json --oss --local-provider ollama -m <model:tag> --sandbox read-only "<prompt>"
# opencode harness; provider declared in a project/profile opencode.json (openai-compatible baseURL)
opencode run --format json -m ollama/<model:tag> "<prompt>"
```

- Codex needs the exact `model:tag`. Without it, it tries to **pull** the model and fails.
- Context is the bottleneck:
  - Codex with the user's global skills sent **79,498 tokens** for a one-line read.
  - With an isolated `CODEX_HOME` it sent **4,158** (−95%).
  - Ollama's default context is 4,096, so a model variant with `num_ctx` 8192 was needed.

## Event schema

Codex `--oss` emits the same stream as Codex (see `codex.md`). opencode emits `step_start`, `text{part.text}` and
`step_finish{part.tokens{total,input,output,reasoning,cache{read,write}}, part.cost}`.

## Subagents

N/A: neither harness spawned subagents with a local model in this test.

## Approvals

Codex: the sandbox, as for cloud Codex. opencode: permission config, unverified. Rook enforces its policy engine for both.

## Token usage

Reported by both. Codex `turn.completed`: 4,554 in / 232 out. opencode `step_finish`: 4,135 total.

## Cost

Reported as **$0** (opencode `cost: 0`; Codex has no cost field). Local inference has no billing.

## Plan usage

N/A: a local model has no plan or quota. Capacity is limited by machine memory instead.

## MCP injection

Codex: as for cloud Codex. opencode: the `mcp` section of its config (an empty `{}` in the test).

## Cancel/Resume

Same as the Codex harness for `--oss`. opencode cancel is unverified.

## Process memory

- Harness: Codex **116 MB**, opencode **370 MB** peak.
- Model server: `llama3.1` 8B occupies **~4.9 GiB** while loaded (unified memory on Apple silicon).

## Version

Ollama `0.40.19`, Codex `0.172.0`, opencode `1.2.24`, model `llama3.1:latest` (8B).

**Quality verdict:** both harnesses worked end to end, but `llama3.1` 8B **failed the task**. It sent malformed
tool arguments (`"True"` string for a boolean) in Codex, and answered without a tool call ("0 lines") in opencode.
Recommendation: a tool-capable coder model with ≥16k context, low-risk tasks only, and an isolated
harness profile.
