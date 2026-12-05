import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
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
