import { Channel, invoke } from "@tauri-apps/api/core";

/** What the backend sends for an attached terminal (`terminal_attach`). */
export type TermMsg =
  | { type: "attached"; state: unknown; input: boolean }
  | { type: "output"; data: string[] }
  | { type: "lagged"; dropped: unknown }
  | { type: "exit"; state: unknown }
  | { type: "error"; message: string };

export interface TerminalApi {
  attach(sessionId: string, onMsg: (m: TermMsg) => void): Promise<void>;
  input(sessionId: string, data: string): Promise<void>;
  detach(sessionId: string): Promise<void>;
}

/** The terminal through the desktop backend (one daemon connection per open terminal). */
export const tauriTerminal: TerminalApi = {
  async attach(sessionId, onMsg) {
    const channel = new Channel<TermMsg>();
    channel.onmessage = onMsg;
    await invoke("terminal_attach", { sessionId, onEvent: channel });
  },
  input: (sessionId, data) => invoke("terminal_input", { sessionId, data }),
  detach: (sessionId) => invoke("terminal_detach", { sessionId }),
};

/** Base64 (as rookd sends output) to bytes; malformed input decodes to nothing. */
export function decode(b64: string): Uint8Array {
  try {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return new Uint8Array();
  }
}

/** The parts of an xterm.js terminal the view uses (a fake in tests). */
export interface TermHandle {
  open(el: HTMLElement): void;
  write(data: string | Uint8Array): void;
  onData(cb: (data: string) => void): { dispose(): void };
  fit(): void;
  /** WebGL renders only the focused terminal (browsers cap WebGL contexts). */
  enableWebgl(): void;
  disableWebgl(): void;
  /** The text the person has selected in the terminal (empty when nothing is). */
  selection?(): string;
  dispose(): void;
}

type XtermModule = { createXterm(): TermHandle };

/**
 * A loader that imports xterm.js on first use and shares that one import from then on. In development
 * React mounts the view twice at once (StrictMode), and two overlapping `import()` calls of the same
 * module can make a webview report "Cannot access ... before initialization". A failed import is
 * forgotten, so the next try starts again.
 */
export function makeXtermLoader(importer: () => Promise<XtermModule>): () => Promise<TermHandle> {
  let loading: Promise<XtermModule> | undefined;
  return async () => {
    loading ??= importer().catch((e) => {
      loading = undefined;
      throw e;
    });
    return (await loading).createXterm();
  };
}

/** Load xterm.js only when a terminal is opened, so it is not in the main bundle. */
export const loadXterm = makeXtermLoader(() => import("./xterm.ts"));
