import type { SessionState } from "@rook/protocol";
import { invoke } from "@tauri-apps/api/core";

/** A stored session row (`sessions.list`). */
export interface SessionRow {
  id: string;
  agent: string;
  state: SessionState | string;
  task: string | null;
  updatedAt: number;
}

/** A session running in this daemon (`sessions.live`). */
export interface LiveSession {
  id: string;
  isolated: boolean;
  rssBytes: number;
}

export interface Overview {
  online: boolean;
  version: string | null;
  running: number;
  sessions: SessionRow[];
  live: Map<string, LiveSession>;
  error: string | null;
}

export const OFFLINE: Overview = {
  online: false,
  version: null,
  running: 0,
  sessions: [],
  live: new Map(),
  error: null,
};

const obj = (v: unknown): Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
const str = (v: unknown): string | null => (typeof v === "string" ? v : null);
const num = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) ? v : 0);
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);

/**
 * Validate what the backend returned. Anything malformed is dropped rather than trusted:
 * rows without an id are skipped and unknown fields are ignored.
 */
export function parseOverview(raw: unknown): Overview {
  const o = obj(raw);
  const status = obj(o.status);
  const sessions: SessionRow[] = arr(o.sessions).flatMap((s) => {
    const r = obj(s);
    const id = str(r.id);
    if (!id) return [];
    return [
      {
        id,
        agent: str(r.agent) ?? "unknown",
        state: str(r.state) ?? "unknown",
        task: str(r.task),
        updatedAt: num(r.updatedAt),
      },
    ];
  });
  const live = new Map<string, LiveSession>();
  for (const l of arr(o.live)) {
    const r = obj(l);
    const id = str(r.id);
    if (id)
      live.set(id, { id, isolated: r.isolated === true, rssBytes: num(obj(r.usage).rssBytes) });
  }
  return {
    online: o.online === true,
    version: str(status.version),
    running: num(status.running),
    sessions: sessions.sort((a, b) => b.updatedAt - a.updatedAt),
    live,
    error: str(o.error),
  };
}

export async function fetchOverview(call: typeof invoke = invoke): Promise<Overview> {
  try {
    return parseOverview(await call("daemon_overview"));
  } catch (e) {
    return { ...OFFLINE, error: String(e) };
  }
}
