import { useState } from "react";

/** Longest reply the daemon accepts. */
export const REPLY_MAX = 20_000;

/**
 * The next message of a conversation, shown while the agent waits for one. Enter sends; Shift+Enter
 * adds a line. The text stays until the daemon has accepted it, so a refusal loses nothing.
 */
export function ReplyBox({ onSend }: { onSend: (text: string) => Promise<void> }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const trimmed = text.trim();
  const problem = trimmed.startsWith("-")
    ? "A reply must not start with '-'."
    : text.length > REPLY_MAX
      ? `A reply can be at most ${REPLY_MAX.toLocaleString()} characters.`
      : null;

  const send = async () => {
    if (busy || trimmed === "" || problem) return;
    setBusy(true);
    setError(null);
    try {
      await onSend(trimmed);
      setText("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      aria-label="Reply"
      onSubmit={(e) => {
        e.preventDefault();
        void send();
      }}
      className="flex flex-col gap-1 border-t border-hud-gold/30 pt-2"
    >
      <label className="font-hud text-[10px] tracking-[0.2em] text-hud-gold" htmlFor="reply-text">
        Waiting for your reply
      </label>
      <textarea
        id="reply-text"
        value={text}
        rows={3}
        disabled={busy}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void send();
          }
        }}
        placeholder="Write your next message…"
        className="resize-none border border-hud-gold/40 bg-hud-gold/[0.05] px-2 py-1 text-sm text-hud-ice placeholder:text-hud-dim focus:border-hud-gold focus:outline-none"
      />
      <div className="flex items-center gap-2">
        <button
          type="submit"
          disabled={busy || trimmed === "" || problem !== null}
          className="border border-hud-gold bg-hud-gold/15 px-3 py-1 font-hud text-xs tracking-[0.2em] text-hud-gold hover:bg-hud-gold/25 disabled:opacity-40"
        >
          Send
        </button>
        <span className="font-hud text-[10px] text-hud-dim">
          Enter to send, Shift+Enter for a new line
        </span>
      </div>
      {(problem || error) && (
        <p role="alert" className="text-xs text-hud-red">
          {problem ?? error}
        </p>
      )}
    </form>
  );
}
