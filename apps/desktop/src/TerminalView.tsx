import { useEffect, useRef, useState } from "react";
import { describeError } from "./errors.ts";
import { decode, loadXterm, type TermHandle, type TerminalApi, tauriTerminal } from "./terminal.ts";

/** A conversation a selection can be shared into. */
export interface ShareTarget {
  id: string;
  label: string;
}

const LAGGED = "\r\n\x1b[33m[rook: some output was skipped]\x1b[0m\r\n";
const exited = (state: unknown) => `\r\n\x1b[2m[session ${String(state)}]\x1b[0m\r\n`;

/**
 * The session's raw terminal. It exists only while shown: mounting attaches (replay, then live
 * output), unmounting detaches and frees xterm.js. Keystrokes go to PTY sessions and to the
 * person's own shell in an assisted session; other structured sessions are read-only.
 */
export function TerminalView({
  sessionId,
  api = tauriTerminal,
  create = loadXterm,
  shareTargets,
  onShare,
  selectionRef,
  assisted = false,
}: {
  sessionId: string;
  /** The session is assisted: this terminal is the person's own shell, not the agent's output. */
  assisted?: boolean;
  api?: TerminalApi;
  create?: () => Promise<TermHandle>;
  /** Conversations a selection can be shared into. */
  shareTargets?: ShareTarget[];
  onShare?: (targetId: string, text: string) => Promise<void>;
  /** Filled with a reader of the terminal's selection while it is mounted (for ⌘L). */
  selectionRef?: { current: (() => string) | null };
}) {
  const box = useRef<HTMLElement>(null);
  const term = useRef<TermHandle | null>(null);
  const [input, setInput] = useState<boolean | null>(null);
  const [ended, setEnded] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [target, setTarget] = useState("");
  const [shareNote, setShareNote] = useState<string | null>(null);

  /** The selected text goes to the chosen conversation; read at click time, so it is current. */
  const share = async () => {
    const text = term.current?.selection?.() ?? "";
    const to = target || shareTargets?.[0]?.id || "";
    if (!onShare || !to) return;
    if (text.trim() === "") {
      setShareNote("Select some text in the terminal first.");
      return;
    }
    try {
      await onShare(to, text);
      setShareNote(`Shared ${text.length.toLocaleString()} characters.`);
    } catch (e) {
      setShareNote(String(e));
    }
  };

  useEffect(() => {
    let gone = false;
    let typing: { dispose(): void } | undefined;
    let resize: ResizeObserver | undefined;
    setInput(null);
    setEnded(null);
    setError(null);
    (async () => {
      const t = await create();
      if (gone || !box.current) {
        t.dispose();
        return;
      }
      term.current = t;
      if (selectionRef) selectionRef.current = () => t.selection?.() ?? "";
      t.open(box.current);
      t.fit();
      if (typeof ResizeObserver !== "undefined") {
        resize = new ResizeObserver(() => t.fit());
        resize.observe(box.current);
      }
      await api.attach(sessionId, (m) => {
        if (gone) return;
        switch (m.type) {
          case "attached":
            setInput(m.input);
            if (m.input) {
              typing = t.onData((d) => {
                api.input(sessionId, d).catch((e) => setError(String(e)));
              });
            }
            break;
          case "output":
            for (const chunk of m.data) t.write(decode(chunk));
            break;
          case "lagged":
            t.write(LAGGED);
            break;
          case "exit":
            t.write(exited(m.state));
            setEnded(String(m.state));
            break;
          case "error":
            setError(m.message);
            break;
        }
      });
    })().catch((e) => {
      if (!gone) setError(describeError(e));
    });
    return () => {
      gone = true;
      typing?.dispose();
      resize?.disconnect();
      void api.detach(sessionId).catch(() => undefined);
      term.current?.dispose();
      term.current = null;
      if (selectionRef) selectionRef.current = null;
    };
  }, [sessionId, api, create, selectionRef]);

  const note =
    error ??
    (ended
      ? assisted
        ? `Shell ${ended}. Turn Assisted off and on again to get a new one.`
        : `Session ${ended}.`
      : assisted && input
        ? "Your own shell, on this computer only. The agent can't run commands; share a selection to show it something."
        : input === false
          ? "Read-only: this agent runs in structured mode."
          : null);
  return (
    <div className="flex h-full min-h-0 flex-col gap-1">
      {onShare && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-hud-dim">
          {shareTargets && shareTargets.length > 0 ? (
            <>
              <label className="flex items-center gap-1">
                Share selection to
                <select
                  aria-label="share target"
                  value={target || shareTargets[0]?.id}
                  onChange={(e) => setTarget(e.target.value)}
                  className="border border-hud-line bg-hud-panel px-1 py-0.5 text-hud-ice"
                >
                  {shareTargets.map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.label}
                    </option>
                  ))}
                </select>
              </label>
              <button
                type="button"
                onClick={() => void share()}
                className="border border-hud-cyan/60 px-2 py-0.5 text-hud-cyan hover:bg-hud-cyan/10"
              >
                Share selection
              </button>
            </>
          ) : (
            <span>Selections go to a conversation that is waiting for a message.</span>
          )}
          {shareNote && <span role="status">{shareNote}</span>}
        </div>
      )}
      {note && (
        <p
          role={error ? "alert" : "note"}
          className={`text-xs ${error ? "break-all whitespace-pre-wrap text-red-400" : "text-neutral-500"}`}
        >
          {note}
        </p>
      )}
      <section
        ref={box}
        aria-label="terminal"
        className="min-h-0 flex-1 rounded bg-neutral-950 p-1"
        onFocus={() => term.current?.enableWebgl()}
        onBlur={() => term.current?.disableWebgl()}
      />
    </div>
  );
}
