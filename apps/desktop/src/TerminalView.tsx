import { useEffect, useRef, useState } from "react";
import { describeError } from "./errors.ts";
import { decode, loadXterm, type TermHandle, type TerminalApi, tauriTerminal } from "./terminal.ts";

const LAGGED = "\r\n\x1b[33m[rook: some output was skipped]\x1b[0m\r\n";
const exited = (state: unknown) => `\r\n\x1b[2m[session ${String(state)}]\x1b[0m\r\n`;

/**
 * The session's raw terminal. It exists only while shown: mounting attaches (replay, then live
 * output), unmounting detaches and frees xterm.js. Keystrokes go to PTY sessions; structured
 * sessions are read-only.
 */
export function TerminalView({
  sessionId,
  api = tauriTerminal,
  create = loadXterm,
}: {
  sessionId: string;
  api?: TerminalApi;
  create?: () => Promise<TermHandle>;
}) {
  const box = useRef<HTMLElement>(null);
  const term = useRef<TermHandle | null>(null);
  const [input, setInput] = useState<boolean | null>(null);
  const [ended, setEnded] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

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
    };
  }, [sessionId, api, create]);

  const note =
    error ??
    (ended
      ? `Session ${ended}.`
      : input === false
        ? "Read-only: this agent runs in structured mode."
        : null);
  return (
    <div className="flex h-full min-h-0 flex-col gap-1">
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
