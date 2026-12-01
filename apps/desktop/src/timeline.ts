import type { AgentEvent } from "@rook/protocol";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";

export interface StoredEvent {
  seq: number;
  event: AgentEvent;
}

export interface Page {
  events: StoredEvent[];
  nextBefore: number | null;
}

export const PAGE_SIZE = 100;
/** While a session runs its timeline re-reads the newest page this often. */
export const LIVE_EVERY_MS = 2000;

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** A page from the wire; events without a numeric seq or an event object are dropped. */
export function parsePage(raw: unknown): Page {
  const o = isObj(raw) ? raw : {};
  const events = Array.isArray(o.events)
    ? o.events.flatMap((e) =>
        isObj(e) && typeof e.seq === "number" && isObj(e.event) && isObj(e.event.kind)
          ? [{ seq: e.seq, event: e.event as unknown as AgentEvent }]
          : [],
      )
    : [];
  return { events, nextBefore: typeof o.nextBefore === "number" ? o.nextBefore : null };
}

export type FetchPage = (sessionId: string, beforeSeq: number | null) => Promise<Page>;

export const fetchPage: FetchPage = async (sessionId, beforeSeq) =>
  parsePage(
    await invoke("events_page", {
      sessionId,
      beforeSeq: beforeSeq ?? undefined,
      limit: PAGE_SIZE,
    }),
  );

export interface Timeline {
  events: StoredEvent[];
  /** More history exists before the first loaded event. */
  hasOlder: boolean;
  loading: boolean;
  error: string | null;
  loadOlder: () => void;
}

/** Merge pages by seq: no duplicates, oldest first. */
export function merge(a: StoredEvent[], b: StoredEvent[]): StoredEvent[] {
  const bySeq = new Map<number, StoredEvent>();
  for (const e of a) bySeq.set(e.seq, e);
  for (const e of b) bySeq.set(e.seq, e);
  return [...bySeq.values()].sort((x, y) => x.seq - y.seq);
}

/**
 * A session's history: the newest page first, older pages on request, and (while `live`) the
 * newest page re-read every couple of seconds so new events appear.
 */
export function useTimeline(
  sessionId: string,
  live: boolean,
  fetcher: FetchPage = fetchPage,
  every = LIVE_EVERY_MS,
): Timeline {
  const [events, setEvents] = useState<StoredEvent[]>([]);
  const [nextBefore, setNextBefore] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    setEvents([]);
    setNextBefore(null);
    setLoading(true);
    setError(null);
    let timer: ReturnType<typeof setTimeout> | undefined;
    let first = true;
    const tick = async () => {
      try {
        const page = await fetcher(sessionId, null);
        if (!alive.current) return;
        setEvents((old) => merge(old, page.events));
        if (first) setNextBefore(page.nextBefore);
        setError(null);
      } catch (e) {
        if (alive.current) setError(String(e));
      }
      if (!alive.current) return;
      first = false;
      setLoading(false);
      if (live) timer = setTimeout(tick, every);
    };
    void tick();
    return () => {
      alive.current = false;
      if (timer) clearTimeout(timer);
    };
  }, [sessionId, live, fetcher, every]);

  const loadOlder = useCallback(() => {
    if (nextBefore === null || loading) return;
    setLoading(true);
    fetcher(sessionId, nextBefore)
      .then((page) => {
        if (!alive.current) return;
        setEvents((old) => merge(page.events, old));
        setNextBefore(page.nextBefore);
      })
      .catch((e) => alive.current && setError(String(e)))
      .finally(() => alive.current && setLoading(false));
  }, [fetcher, sessionId, nextBefore, loading]);

  return { events, hasOlder: nextBefore !== null, loading, error, loadOlder };
}
