import type { SessionCard } from "@rook/protocol";
import { Channel, invoke } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";

/** What the backend's board watcher sends (`board_watch`). */
export type BoardMsg =
  | { type: "snapshot"; cards: unknown; seq: unknown; version: string | null }
  | { type: "delta"; cards: unknown; removed: unknown }
  | { type: "offline"; error: string | null };

export type Connection = "connecting" | "online" | "offline";

export interface BoardState {
  connection: Connection;
  /** Set when the daemon is there but failed (not when it simply is not running). */
  error: string | null;
  version: string | null;
  cards: ReadonlyMap<string, SessionCard>;
}

export const INITIAL: BoardState = {
  connection: "connecting",
  error: null,
  version: null,
  cards: new Map(),
};

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** Cards from the wire; anything without an id is dropped, not trusted. */
function cardsOf(v: unknown): SessionCard[] {
  if (!Array.isArray(v)) return [];
  return v.flatMap((c) => {
    if (!isObj(c) || typeof c.id !== "string") return [];
    const children = Array.isArray(c.children)
      ? c.children.filter((x): x is string => typeof x === "string")
      : [];
    return [{ ...(c as unknown as SessionCard), children }];
  });
}

/** Apply one message. Unchanged cards keep their object identity, so memoized views skip them. */
export function reduce(state: BoardState, msg: BoardMsg): BoardState {
  switch (msg.type) {
    case "snapshot": {
      const cards = new Map<string, SessionCard>();
      for (const c of cardsOf(msg.cards)) cards.set(c.id, c);
      return { connection: "online", error: null, version: msg.version ?? null, cards };
    }
    case "delta": {
      const cards = new Map(state.cards);
      for (const c of cardsOf(msg.cards)) cards.set(c.id, c);
      if (Array.isArray(msg.removed)) {
        for (const id of msg.removed) if (typeof id === "string") cards.delete(id);
      }
      return { ...state, cards };
    }
    case "offline":
      return { ...state, connection: "offline", error: msg.error ?? null };
  }
}

type Schedule = (flush: () => void) => () => void;

const nextFrame: Schedule = (flush) => {
  const id = requestAnimationFrame(flush);
  return () => cancelAnimationFrame(id);
};

/**
 * The board for React: messages are buffered and applied once per frame, so a burst of deltas
 * costs one render (react-realtime-ui rule 1).
 */
export class BoardStore {
  private state: BoardState = INITIAL;
  private pending: BoardMsg[] = [];
  private cancel: (() => void) | null = null;
  private listeners = new Set<() => void>();

  constructor(private schedule: Schedule = nextFrame) {}

  push(msg: BoardMsg): void {
    this.pending.push(msg);
    if (!this.cancel) this.cancel = this.schedule(() => this.flush());
  }

  /** Apply everything buffered now. */
  flush(): void {
    this.cancel = null;
    if (this.pending.length === 0) return;
    const msgs = this.pending;
    this.pending = [];
    this.state = msgs.reduce(reduce, this.state);
    for (const l of this.listeners) l();
  }

  /** Stop a scheduled flush (the buffered messages stay). */
  dispose(): void {
    this.cancel?.();
    this.cancel = null;
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): BoardState => this.state;
}

/** Start the backend watcher and feed its messages into `store`. */
export async function watchBoard(
  store: BoardStore,
  call: typeof invoke = invoke,
  makeChannel: () => Channel<BoardMsg> = () => new Channel<BoardMsg>(),
): Promise<void> {
  const channel = makeChannel();
  channel.onmessage = (msg) => store.push(msg);
  try {
    await call("board_watch", { onEvent: channel });
  } catch (e) {
    store.push({ type: "offline", error: String(e) });
  }
}

/** A narrow view of the board: the component re-renders only when the selected value changes. */
export function useBoard<T>(store: BoardStore, select: (s: BoardState) => T): T {
  return useSyncExternalStore(store.subscribe, () => select(store.getSnapshot()));
}

/** Root sessions grouped by working directory, newest activity first. */
export function rootsByCwd(cards: ReadonlyMap<string, SessionCard>): [string, string[]][] {
  const groups = new Map<string, SessionCard[]>();
  for (const c of cards.values()) {
    if (c.parentId && cards.has(c.parentId)) continue;
    const list = groups.get(c.cwd) ?? [];
    list.push(c);
    groups.set(c.cwd, list);
  }
  const newest = (list: SessionCard[]) => Math.max(...list.map((c) => c.updatedAt));
  return [...groups.entries()]
    .sort((a, b) => newest(b[1]) - newest(a[1]) || a[0].localeCompare(b[0]))
    .map(([cwd, list]) => [
      cwd,
      list.sort((a, b) => b.updatedAt - a.updatedAt || a.id.localeCompare(b.id)).map((c) => c.id),
    ]);
}

/**
 * Every session the keyboard can land on, top to bottom as the board draws them: each root, then
 * the subagents under it (depth first; a cycle is cut, never followed).
 */
export function navOrder(
  cards: ReadonlyMap<string, SessionCard>,
  roots: readonly string[],
): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const walk = (id: string) => {
    if (seen.has(id)) return;
    const c = cards.get(id);
    if (!c) return;
    seen.add(id);
    out.push(id);
    for (const child of c.children) walk(child);
  };
  for (const id of roots) walk(id);
  return out;
}

/** The root session a card sits under (itself when it is one). */
export function rootOf(cards: ReadonlyMap<string, SessionCard>, id: string): string {
  const seen = new Set<string>();
  let at = id;
  while (!seen.has(at)) {
    seen.add(at);
    const parent = cards.get(at)?.parentId;
    if (!parent || !cards.has(parent)) return at;
    at = parent;
  }
  return id;
}
