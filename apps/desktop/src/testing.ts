import type { SessionCard } from "@rook/protocol";
import { afterAll, beforeAll } from "vitest";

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

/**
 * jsdom has no layout: give the viewport a size and every row a height, as a browser would,
 * so virtualized lists have rows to show. Call at the top of a test file.
 */
export function stubLayout(width = 800, height = 600, row = 150): void {
  const sizes = { clientWidth: width, clientHeight: height, offsetHeight: row };
  const original = new Map<string, PropertyDescriptor | undefined>();
  beforeAll(() => {
    for (const [k, v] of Object.entries(sizes)) {
      original.set(k, Object.getOwnPropertyDescriptor(HTMLElement.prototype, k));
      Object.defineProperty(HTMLElement.prototype, k, { configurable: true, get: () => v });
    }
  });
  afterAll(() => {
    for (const [k, d] of original) if (d) Object.defineProperty(HTMLElement.prototype, k, d);
  });
}
