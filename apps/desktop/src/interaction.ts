export interface Interaction {
  /** Clicks open sessions, and the pane edge can be dragged. */
  mouse: boolean;
}

export const MOUSE_ON: Interaction = { mouse: true };

const KEY = "rook.interaction";

export function loadInteraction(storage: Pick<Storage, "getItem"> = localStorage): Interaction {
  try {
    const raw = JSON.parse(storage.getItem(KEY) ?? "null");
    if (typeof raw !== "object" || raw === null) return MOUSE_ON;
    return { mouse: raw.mouse !== false };
  } catch {
    return MOUSE_ON;
  }
}

export function saveInteraction(
  value: Interaction,
  storage: Pick<Storage, "setItem"> = localStorage,
): void {
  storage.setItem(KEY, JSON.stringify(value));
}

/** Width of the session list. The chat fills whatever width is left. */
export const PANE_DEFAULT = 300;
export const PANE_MIN = 220;
export const PANE_MAX = 420;

export function clampPane(width: number): number {
  return Math.min(PANE_MAX, Math.max(PANE_MIN, Math.round(width)));
}

const PANE_KEY = "rook.sessionsWidth";

export function loadPane(storage: Pick<Storage, "getItem"> = localStorage): number {
  const raw = storage.getItem(PANE_KEY);
  if (raw === null || raw.trim() === "") return PANE_DEFAULT;
  const n = Number(raw);
  return Number.isFinite(n) ? clampPane(n) : PANE_DEFAULT;
}

export function savePane(width: number, storage: Pick<Storage, "setItem"> = localStorage): void {
  storage.setItem(PANE_KEY, String(clampPane(width)));
}
