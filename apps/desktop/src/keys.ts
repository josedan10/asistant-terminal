/** A key the window saw. Modifier keys themselves are ignored. */
export interface KeyInput {
  key: string;
  ctrl: boolean;
  meta: boolean;
  alt: boolean;
}

export interface KeyState {
  count: string;
  /** "g" waits for a second g. "w" is the rest of a Ctrl-w window command. */
  prefix: "" | "g" | "w";
  at: number;
}

export const EMPTY_KEYS: KeyState = { count: "", prefix: "", at: 0 };

const PREFIX_MS = 1000;

export type Action =
  | { type: "idle" }
  | { type: "move"; by: number }
  | { type: "goto"; where: "first" | "last" | number }
  | { type: "open" }
  | { type: "close" }
  | { type: "cycle-pane" }
  | { type: "page"; by: number }
  | { type: "zoom"; to: "in" | "out" | "board" }
  | { type: "canvas-zoom"; by: 1 | -1 }
  | { type: "help" };

export interface KeyResult {
  state: KeyState;
  action: Action;
  /** The browser must not also handle this key (find, bookmark, close tab). */
  prevent: boolean;
}

const MODIFIERS = new Set(["Control", "Shift", "Meta", "Alt"]);

function counted(count: string, fallback: number): number {
  if (!count) return fallback;
  const n = Number.parseInt(count, 10);
  return n > 0 ? n : fallback;
}

function cleared(now: number): KeyState {
  return { count: "", prefix: "", at: now };
}

function idle(state: KeyState, prevent = false): KeyResult {
  return { state, action: { type: "idle" }, prevent };
}

function done(action: Action, now: number): KeyResult {
  return { state: cleared(now), action, prevent: true };
}

/**
 * Vim motions for whichever region has the focus. Counts (`4j`, `2gg`) and the Ctrl-w
 * window commands work (`Ctrl-w w` changes the focus, `Ctrl-w <` and `>` zoom out and in). A leader expires after one second.
 */
export function reduceKey(prev: KeyState, input: KeyInput, now: number): KeyResult {
  if (MODIFIERS.has(input.key)) return idle(prev);
  if (input.meta || input.alt) return idle(cleared(now));

  const expired = prev.prefix !== "" && now - prev.at > PREFIX_MS;
  const state: KeyState = expired ? { count: prev.count, prefix: "", at: now } : prev;

  if (input.ctrl && input.key.toLowerCase() === "w" && state.prefix !== "w") {
    return idle({ count: state.count, prefix: "w", at: now }, true);
  }

  if (state.prefix === "w") {
    if (/^[1-9]$/.test(input.key) || (input.key === "0" && state.count !== "")) {
      return idle({ count: state.count + input.key, prefix: "w", at: now }, true);
    }
    // Ctrl-w w and Ctrl-w Ctrl-w both switch, so releasing Ctrl early still works.
    if (input.key.toLowerCase() === "w") return done({ type: "cycle-pane" }, now);
    if (input.key === "h" || input.key === "ArrowLeft") return done({ type: "close" }, now);
    if (input.key === "l" || input.key === "ArrowRight") return done({ type: "open" }, now);
    if (input.key === "<" || input.key === "-") return done({ type: "zoom", to: "out" }, now);
    if (input.key === ">" || input.key === "+") return done({ type: "zoom", to: "in" }, now);
    if (input.key === "=") return done({ type: "zoom", to: "board" }, now);
    return idle(cleared(now), true);
  }

  if (input.key === "g" && !input.ctrl) {
    if (state.prefix === "g") {
      if (state.count) return done({ type: "goto", where: Number.parseInt(state.count, 10) }, now);
      return done({ type: "goto", where: "first" }, now);
    }
    return idle({ count: state.count, prefix: "g", at: now }, true);
  }

  if (state.prefix === "g") return reduceKey(cleared(now), input, now);

  if (/^[1-9]$/.test(input.key) || (input.key === "0" && state.count !== "")) {
    return idle({ count: state.count + input.key, prefix: "", at: now }, true);
  }
  if (input.key === "0" && !input.ctrl) return done({ type: "goto", where: "first" }, now);

  if (input.key === "G" && !input.ctrl) {
    if (state.count) return done({ type: "goto", where: Number.parseInt(state.count, 10) }, now);
    return done({ type: "goto", where: "last" }, now);
  }

  const down = input.key === "j" || input.key === "ArrowDown";
  const up = input.key === "k" || input.key === "ArrowUp";
  if ((down || up) && !input.ctrl) {
    return done({ type: "move", by: counted(state.count, 1) * (down ? 1 : -1) }, now);
  }
  if (input.ctrl && (input.key === "d" || input.key === "u")) {
    return done({ type: "page", by: counted(state.count, 8) * (input.key === "d" ? 1 : -1) }, now);
  }
  if (input.ctrl && (input.key === "f" || input.key === "b")) {
    return done({ type: "page", by: counted(state.count, 16) * (input.key === "f" ? 1 : -1) }, now);
  }

  if ((input.key === "l" || input.key === "Enter" || input.key === "ArrowRight") && !input.ctrl) {
    return done({ type: "open" }, now);
  }
  if ((input.key === "h" || input.key === "Escape" || input.key === "ArrowLeft") && !input.ctrl) {
    return done({ type: "close" }, now);
  }
  if ((input.key === "+" || input.key === "=") && !input.ctrl)
    return done({ type: "canvas-zoom", by: 1 }, now);
  if (input.key === "-" && !input.ctrl) return done({ type: "canvas-zoom", by: -1 }, now);
  if (input.key === "?" && !input.ctrl) return done({ type: "help" }, now);

  return idle(state.count || state.prefix ? cleared(now) : state);
}

/** True for a focused control that Enter or Space activates natively, so motions leave it alone. */
export function isActivatable(target: EventTarget | null, key: string): boolean {
  if (key !== "Enter" && key !== " ") return false;
  if (!(target instanceof HTMLElement)) return false;
  return target.closest("button, a[href], summary, [role='button'], [role='tab']") !== null;
}

/** True while the user is typing into a field or the terminal, so motions stay out of it. */
export function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  if (target.isContentEditable) return true;
  return target.closest(".xterm") !== null;
}
