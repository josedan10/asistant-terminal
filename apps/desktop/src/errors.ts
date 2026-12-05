/**
 * An error as text that says where it happened: the message and the first few stack frames. A
 * webview's bare `TypeError: Attempted to assign to readonly property.` names no file or function,
 * which makes it impossible to chase. The page's own address is cut from each frame to keep lines short.
 */
export function describeError(e: unknown, frames = 5): string {
  const head = String(e);
  if (!(e instanceof Error) || !e.stack) return head;
  const origin = typeof location === "undefined" ? "" : location.origin;
  const lines = e.stack
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l !== "" && l !== head && !l.startsWith(`${e.name}:`))
    .slice(0, frames)
    .map((l) => l.replace(/^at\s+/, ""))
    .map((l) => `  at ${origin ? l.split(`${origin}/`).join("") : l}`);
  return [head, ...lines].join("\n");
}
