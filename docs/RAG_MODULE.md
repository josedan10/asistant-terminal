# Codebase RAG (Complementary Module)

> Now part of the Context Broker as an optional, later retrieval tool. See `CONTEXT_OPTIMIZATION.md`.

> **Note**: Decision & Amendment Memory is the higher priority for improving how you work. Classic codebase RAG is useful for grounding in current files and can be added later as a complementary feature.

## Decision: no cloud RAG (2026-11-28)

- **Code retrieval stays local** on the computer that runs the agents: Serena (LSP), the tree-sitter repo map and text search. Code and code embeddings are **never** uploaded to a cloud RAG service.
- **Optional local semantic index**, only if retrieval proves insufficient: `sqlite-vec` on disk, with embeddings from a small model via Ollama that is loaded only while indexing (no idle memory cost).
- **Decision & Amendment Memory** may sync through the sync service (Supabase pgvector). Embeddings are computed locally, and access is isolated per user (RLS). With end-to-end encryption, search runs locally after sync.
- **Revisit only if:** several worker computers need a shared index, code must be searched while the computer is offline, or repos are too large to index locally. Even then, sync repo maps and summaries for opted-in projects, not raw code.

Why: privacy (code and embeddings stay on the device), works offline, no re-embedding cost or sync drift, and symbol/structure retrieval works better for code than vectors.

## Purpose

Ground AI responses in the actual project codebase, docs, and selected code.

## When to add

After Decision & Amendment Memory is in place (Phase 6+).

See `docs/DECISION_MEMORY.md` for the primary learning mechanism.
