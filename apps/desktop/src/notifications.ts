import type { SessionCard } from "@rook/protocol";
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import { useEffect, useRef } from "react";
import { type BoardStore, useBoard } from "./board.ts";

export type Kind = "approval" | "finished" | "errored";
export type Prefs = Record<Kind, boolean>;

/** Opt-in: nothing is shown until the user turns a kind on. */
export const NO_PREFS: Prefs = { approval: false, finished: false, errored: false };

export interface Notice {
  kind: Kind;
  /** The root session it is about. */
  id: string;
  title: string;
  body: string;
}

/**
 * What changed between two boards that deserves a notification. Only root sessions count (a
 * subagent finishing is not news), nothing fires for sessions already on the board when the
 * first snapshot arrives, and the text is only the agent name and task, never agent output.
 */
export function diff(
  prev: ReadonlyMap<string, SessionCard>,
  next: ReadonlyMap<string, SessionCard>,
  prefs: Prefs,
): Notice[] {
  const out: Notice[] = [];
  for (const card of next.values()) {
    if (card.parentId) continue;
    const before = prev.get(card.id);
    const body = card.task ?? card.id;
    if (prefs.approval && card.pendingApprovals > (before?.pendingApprovals ?? 0)) {
      out.push({ kind: "approval", id: card.id, title: `${card.agent} needs approval`, body });
    }
    if (!before) continue;
    if (prefs.finished && before.state !== "done" && card.state === "done") {
      out.push({ kind: "finished", id: card.id, title: `${card.agent} finished`, body });
    }
    if (prefs.errored && before.state !== "failed" && card.state === "failed") {
      out.push({ kind: "errored", id: card.id, title: `${card.agent} failed`, body });
    }
  }
  return out;
}

export interface Notifier {
  granted(): Promise<boolean>;
  request(): Promise<boolean>;
  send(n: { title: string; body: string }): void;
}

export const tauriNotifier: Notifier = {
  granted: () => isPermissionGranted(),
  request: async () => (await requestPermission()) === "granted",
  send: (n) => sendNotification(n),
};

const KEY = "rook.notifications";

export function loadPrefs(storage: Pick<Storage, "getItem"> = localStorage): Prefs {
  try {
    const raw = JSON.parse(storage.getItem(KEY) ?? "null");
    if (typeof raw !== "object" || raw === null) return NO_PREFS;
    return {
      approval: raw.approval === true,
      finished: raw.finished === true,
      errored: raw.errored === true,
    };
  } catch {
    return NO_PREFS;
  }
}

export function savePrefs(prefs: Prefs, storage: Pick<Storage, "setItem"> = localStorage): void {
  try {
    storage.setItem(KEY, JSON.stringify(prefs));
  } catch {
    /* preferences are a convenience: fall back to this run's choice */
  }
}

/**
 * Notify about board changes while the window is in the background. The first snapshot after
 * connecting only sets the baseline.
 */
export function useNotifications(
  store: BoardStore,
  prefs: Prefs,
  notifier: Notifier = tauriNotifier,
  focused: () => boolean = () => document.hasFocus(),
): void {
  const cards = useBoard(store, (s) => s.cards);
  const online = useBoard(store, (s) => s.connection === "online");
  const prev = useRef<ReadonlyMap<string, SessionCard> | null>(null);
  useEffect(() => {
    if (!online) {
      prev.current = null;
      return;
    }
    const before = prev.current;
    prev.current = cards;
    if (!before || focused()) return;
    const notices = diff(before, cards, prefs);
    if (notices.length === 0) return;
    void notifier.granted().then((ok) => {
      if (ok) for (const n of notices) notifier.send({ title: n.title, body: n.body });
    });
  }, [cards, online, prefs, notifier, focused]);
}
