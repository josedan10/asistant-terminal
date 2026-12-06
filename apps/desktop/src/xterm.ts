import { FitAddon } from "@xterm/addon-fit";
import type { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type { TermHandle } from "./terminal.ts";

export function createXterm(): TermHandle {
  // Scrollback matches the daemon's ring buffer (5k lines). A local, not a module-level constant:
  // nothing here can be read before it is set, however the module happens to be loaded.
  const scrollback = 5000;
  const term = new Terminal({
    scrollback,
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: 12,
    theme: { background: "#0a0a0a" },
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  let webgl: WebglAddon | null = null;
  let focused = false;
  let gone = false;
  // The WebGL addon is optional and large, so it is loaded when a terminal is first focused, and
  // a failure to load it only costs WebGL: the plain DOM renderer stays.
  let addon: Promise<(new () => WebglAddon) | null> | undefined;
  const loadAddon = () => {
    addon ??= import("@xterm/addon-webgl").then(
      (m) => m.WebglAddon,
      () => null,
    );
    return addon;
  };
  const dropWebgl = () => {
    webgl?.dispose();
    webgl = null;
  };
  return {
    open: (el) => term.open(el),
    write: (data) => term.write(data),
    onData: (cb) => term.onData(cb),
    selection: () => (term.hasSelection() ? term.getSelection() : ""),
    fit: () => {
      try {
        fit.fit();
      } catch {
        // Not laid out yet: the next resize fits it.
      }
    },
    enableWebgl: () => {
      focused = true;
      if (webgl) return;
      void loadAddon().then((Webgl) => {
        // Focus may have moved on, or the terminal closed, while it loaded.
        if (!Webgl || !focused || gone || webgl) return;
        try {
          const next = new Webgl();
          next.onContextLoss(dropWebgl);
          term.loadAddon(next);
          webgl = next;
        } catch {
          webgl = null; // No WebGL: the DOM renderer stays.
        }
      });
    },
    disableWebgl: () => {
      focused = false;
      dropWebgl();
    },
    dispose: () => {
      gone = true;
      dropWebgl();
      term.dispose();
    },
  };
}
