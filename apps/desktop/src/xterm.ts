import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type { TermHandle } from "./terminal.ts";

/** Scrollback matches the daemon's ring buffer (5k lines). */
export const SCROLLBACK = 5000;

export function createXterm(): TermHandle {
  const term = new Terminal({
    scrollback: SCROLLBACK,
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: 12,
    theme: { background: "#0a0a0a" },
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  let webgl: WebglAddon | null = null;
  const dropWebgl = () => {
    webgl?.dispose();
    webgl = null;
  };
  return {
    open: (el) => term.open(el),
    write: (data) => term.write(data),
    onData: (cb) => term.onData(cb),
    fit: () => {
      try {
        fit.fit();
      } catch {
        // Not laid out yet: the next resize fits it.
      }
    },
    enableWebgl: () => {
      if (webgl) return;
      try {
        webgl = new WebglAddon();
        webgl.onContextLoss(dropWebgl);
        term.loadAddon(webgl);
      } catch {
        webgl = null; // No WebGL: the DOM renderer stays.
      }
    },
    disableWebgl: dropWebgl,
    dispose: () => {
      dropWebgl();
      term.dispose();
    },
  };
}
