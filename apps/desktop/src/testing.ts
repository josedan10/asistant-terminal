import type { SessionCard } from "@rook/protocol";

/** A session card for tests, with every required field filled in. */
export function card(id: string, extra: Partial<SessionCard> = {}): SessionCard {
  return {
    id,
    rootId: id,
    agent: "claude",
    state: "running",
    cwd: "/work",
    createdAt: 1,
    updatedAt: 1,
    tokens: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, reasoning: 0 },
    costUsd: 0,
    costEstimatedUsd: 0,
    unpricedTurns: 0,
    pendingApprovals: 0,
    children: [],
    ...extra,
  };
}
