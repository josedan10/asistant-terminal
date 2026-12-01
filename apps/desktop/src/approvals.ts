import type { Risk } from "@rook/protocol";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { type BoardStore, useBoard } from "./board.ts";

/** While something waits, re-read the list so expired requests drop off. */
export const APPROVALS_EVERY_MS = 5000;

export interface Approval {
  id: string;
  sessionId: string;
  rootId: string;
  agent: string;
  tool: string;
  action: string;
  risk: Risk;
  canAllow: boolean;
  createdAt: number;
  expiresAt: number;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** `approvals.list` reply → requests; malformed entries are dropped. */
export function parseApprovals(raw: unknown): Approval[] {
  const list = isObj(raw) && Array.isArray(raw.approvals) ? raw.approvals : [];
  return list.flatMap((a) =>
    isObj(a) &&
    typeof a.id === "string" &&
    typeof a.sessionId === "string" &&
    typeof a.tool === "string" &&
    typeof a.action === "string" &&
    typeof a.expiresAt === "number"
      ? [
          {
            id: a.id,
            sessionId: a.sessionId,
            rootId: typeof a.rootId === "string" ? a.rootId : a.sessionId,
            agent: typeof a.agent === "string" ? a.agent : "agent",
            tool: a.tool,
            action: a.action,
            risk: a.risk === "high" ? "high" : "low",
            canAllow: a.canAllow === true,
            createdAt: typeof a.createdAt === "number" ? a.createdAt : 0,
            expiresAt: a.expiresAt,
          } satisfies Approval,
        ]
      : [],
  );
}

export type Fetcher = () => Promise<Approval[]>;
export type Resolver = (id: string, allow: boolean, alwaysTool?: string) => Promise<void>;

export const fetchApprovals: Fetcher = async () => parseApprovals(await invoke("approvals_list"));

export const resolveApproval: Resolver = async (id, allow, alwaysTool) => {
  await invoke("approvals_resolve", { id, allow, alwaysTool: alwaysTool ?? null });
};

/**
 * The inbox: reads the list whenever the board's pending count changes and polls while anything
 * waits. `resolve` answers one request and removes it at once.
 */
export function useApprovals(
  store: BoardStore,
  fetcher: Fetcher = fetchApprovals,
  resolver: Resolver = resolveApproval,
  every = APPROVALS_EVERY_MS,
) {
  const pending = useBoard(store, (s) => {
    let n = 0;
    for (const c of s.cards.values()) n += c.pendingApprovals;
    return n;
  });
  const [items, setItems] = useState<Approval[]>([]);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);

  const refresh = useCallback(async () => {
    try {
      const next = await fetcher();
      if (alive.current) setItems(next);
    } catch (e) {
      if (alive.current) setError(String(e));
    }
  }, [fetcher]);

  useEffect(() => {
    alive.current = true;
    if (pending === 0) {
      setItems([]);
      return () => {
        alive.current = false;
      };
    }
    void refresh();
    const timer = setInterval(() => void refresh(), every);
    return () => {
      alive.current = false;
      clearInterval(timer);
    };
  }, [pending, every, refresh]);

  const resolve = useCallback(
    async (id: string, allow: boolean, alwaysTool?: string) => {
      setError(null);
      try {
        await resolver(id, allow, alwaysTool);
        setItems((cur) => cur.filter((a) => a.id !== id));
        void refresh();
      } catch (e) {
        setError(String(e));
        void refresh();
      }
    },
    [resolver, refresh],
  );

  return { items, error, resolve };
}
