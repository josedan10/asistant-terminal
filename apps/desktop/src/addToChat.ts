import type { ShareTarget } from "./TerminalView.tsx";

/** The key that adds the highlighted text to a conversation's next message: ⌘L, as in Cursor. */
export function isAddToChatKey(e: {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}): boolean {
  return e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "l";
}

/** Where the highlighted text came from, which names it in the shared list. */
export type SelectionFrom = "terminal" | "timeline";

/**
 * The text to add. A terminal selection wins (xterm draws its own, outside the page's selection);
 * otherwise the page selection, if it has more than whitespace.
 */
export function pickSelection(
  terminal: string,
  page: string,
): { text: string; from: SelectionFrom } | null {
  if (terminal.trim() !== "") return { text: terminal, from: "terminal" };
  if (page.trim() !== "") return { text: page, from: "timeline" };
  return null;
}

/**
 * The conversation the text goes to: the open session when it is waiting for a message, else the
 * one that most recently started waiting (targets come newest first).
 */
export function pickTarget(
  openId: string,
  openIsWaiting: boolean,
  targets: readonly ShareTarget[],
): ShareTarget | null {
  if (openIsWaiting) return targets.find((t) => t.id === openId) ?? { id: openId, label: openId };
  return targets[0] ?? null;
}
