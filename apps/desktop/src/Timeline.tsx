import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  type ChatItem,
  filterSpeakers,
  type Speaker,
  type Status,
  type Tone,
  toItems,
} from "./chat.ts";
import { Markdown } from "./Markdown.tsx";
import { useMainKeys } from "./mainFocus.ts";
import { type FetchPage, useTimeline } from "./timeline.ts";

/** A line's time; empty when it is not known (a team's goal has none). */
const time = (ts: number) => (ts > 0 ? new Date(ts).toLocaleTimeString([], { hour12: false }) : "");

/** What a row shows: a chat line, whatever its key. */
type Line = Omit<ChatItem, "key">;

const TONE_TEXT: Record<Tone, string> = {
  neutral: "text-hud-ice",
  ok: "text-hud-green",
  warn: "text-hud-gold",
  fail: "text-hud-red",
};

/** An action's tag is the agent's cyan unless it needs attention. */
const LABEL: Record<Tone, string> = {
  neutral: "text-hud-cyan",
  ok: "text-hud-green",
  warn: "text-hud-gold",
  fail: "text-hud-red",
};

const RAIL: Record<Tone, string> = {
  neutral: "border-hud-line",
  ok: "border-hud-green/60",
  warn: "border-hud-gold/70",
  fail: "border-hud-red/70",
};

/** The status glyph differs in shape, not only color: ring, check, cross. */
const GLYPH: Record<Status, { mark: string; text: string; word: string }> = {
  pending: { mark: "◌", text: "text-hud-cyan hud-pulse", word: "running" },
  ok: { mark: "✓", text: "text-hud-green", word: "done" },
  failed: { mark: "✗", text: "text-hud-red", word: "failed" },
};

/** Your message: gold, on the right. */
function YouLine({ i }: { i: Line }) {
  return (
    <div className="flex justify-end py-1.5 pl-10">
      <div className="max-w-[88%] border border-hud-gold/40 bg-hud-gold/[0.08] px-3 py-2">
        <p className="mb-1 flex items-center justify-end gap-2 font-hud text-[10px] tracking-[0.2em] text-hud-gold">
          <span className="text-hud-dim">{time(i.ts)}</span>
          <span>
            <span className="sr-only">You said: </span>YOU ›
          </span>
        </p>
        <p className="whitespace-pre-wrap break-words text-sm text-hud-ice">{i.text}</p>
      </div>
    </div>
  );
}

/** The agent's own words: cyan, on the left, with a cut corner and a bright edge. */
function AgentLine({ i }: { i: Line }) {
  return (
    <div className="flex py-1.5 pr-10">
      <div className="hud-plate max-w-[92%] border-l-2 border-hud-cyan bg-hud-cyan/[0.06] px-3 py-2">
        <p className="mb-1 flex items-center gap-2 font-hud text-[10px] tracking-[0.2em] text-hud-cyan">
          <span>
            <span className="sr-only">Agent said: </span>◈ {i.label}
          </span>
          <span className="text-hud-dim">{time(i.ts)}</span>
        </p>
        <Markdown text={i.text} className="min-w-0 text-sm text-hud-ice" />
      </div>
    </div>
  );
}

/** Something the agent did or asked to do: a compact mono line with its outcome. */
function ActionLine({ i }: { i: Line }) {
  const glyph = i.status ? GLYPH[i.status] : null;
  return (
    <div className="py-0.5 pl-3 pr-10">
      <div className={`flex items-baseline gap-2 border-l-2 pl-2 font-hud text-xs ${RAIL[i.tone]}`}>
        <span className="sr-only">Agent action: </span>
        {glyph && (
          <span aria-hidden="true" className={`w-3 shrink-0 ${glyph.text}`}>
            {glyph.mark}
          </span>
        )}
        <span className={`shrink-0 tracking-wider ${LABEL[i.tone]}`}>{i.label}</span>
        <span className="min-w-0 flex-1 whitespace-pre-wrap break-words text-hud-dim">
          {i.text}
        </span>
        {glyph && <span className="sr-only">{glyph.word}</span>}
        <span className="shrink-0 text-[10px] text-hud-dim/70">{time(i.ts)}</span>
      </div>
    </div>
  );
}

/** Rook's own bookkeeping: small, centered, out of the way. */
function SystemLine({ i }: { i: Line }) {
  return (
    <p
      className={`py-0.5 text-center font-hud text-[10px] tracking-[0.15em] ${i.tone === "neutral" ? "text-hud-dim" : TONE_TEXT[i.tone]}`}
    >
      <span className="sr-only">System: </span>— {i.label} · {i.text}
      {i.ts > 0 ? ` · ${time(i.ts)}` : ""} —
    </p>
  );
}

/** One line of a conversation, drawn by who said it. */
export const Row = memo(function Row({ i }: { i: Line }) {
  switch (i.speaker) {
    case "you":
      return <YouLine i={i} />;
    case "agent":
      return <AgentLine i={i} />;
    case "action":
      return <ActionLine i={i} />;
    case "system":
      return <SystemLine i={i} />;
  }
});

/** A session as a conversation, newest at the bottom; older pages load on request. */
export function Timeline({
  sessionId,
  live,
  fetcher,
  speakers,
}: {
  sessionId: string;
  live: boolean;
  fetcher?: FetchPage;
  /** Show only these speakers (all by default). */
  speakers?: readonly Speaker[];
}) {
  const t = useTimeline(sessionId, live, fetcher);
  const only = speakers?.join(",");
  // biome-ignore lint/correctness/useExhaustiveDependencies: `only` is the content of `speakers`
  const rows = useMemo(() => {
    const items = toItems(t.events);
    return speakers ? filterSpeakers(items, speakers) : items;
  }, [t.events, only]);
  const scroller = useRef<HTMLDivElement>(null);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => 48,
    getItemKey: (i) => rows[i]?.key ?? i,
    overscan: 10,
  });
  const lastKey = rows.at(-1)?.key;
  const stick = useRef(true);
  // The step the keys are on. null follows the newest step.
  const [step, setStep] = useState<number | null>(null);
  const last = rows.length - 1;
  const at = step === null ? null : Math.min(step, last);
  const active = useMainKeys((action) => {
    if (rows.length === 0) return false;
    let next: number;
    if (action.type === "move" || action.type === "page") {
      next = Math.min(last, Math.max(0, (at ?? last) + action.by));
    } else if (action.type === "goto") {
      next =
        action.where === "first"
          ? 0
          : action.where === "last"
            ? last
            : Math.min(rows.length, Math.max(1, action.where)) - 1;
    } else return false;
    setStep(next);
    virtual.scrollToIndex(next, { align: "auto" });
    return true;
  });
  // Follow new events only while the reader is at the bottom (one scroll per change).
  useEffect(() => {
    if (lastKey !== undefined && stick.current)
      virtual.scrollToIndex(rows.length - 1, { align: "end" });
  }, [lastKey, rows.length, virtual]);
  const onScroll = () => {
    const el = scroller.current;
    if (el) stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
  };
  return (
    <div className="flex h-full min-h-0 flex-col">
      {t.hasOlder && (
        <button
          type="button"
          onClick={t.loadOlder}
          disabled={t.loading}
          className="mb-1 self-start border border-hud-line px-2 py-0.5 font-hud text-xs text-hud-cyan hover:bg-hud-cyan/10 disabled:opacity-50"
        >
          Load older events
        </button>
      )}
      {t.error && (
        <p role="alert" className="text-xs text-hud-red">
          {t.error}
        </p>
      )}
      {!t.loading && rows.length === 0 && !t.error && (
        <p className="font-hud text-xs text-hud-dim">No events yet.</p>
      )}
      <div ref={scroller} onScroll={onScroll} className="min-h-0 flex-1 overflow-auto pr-1">
        <ul
          aria-label="timeline"
          className="relative w-full"
          style={{ height: virtual.getTotalSize() }}
        >
          {virtual.getVirtualItems().map((item) => {
            const i = rows[item.index];
            if (!i) return null;
            return (
              <li
                key={item.key}
                data-index={item.index}
                ref={virtual.measureElement}
                aria-current={active && item.index === at ? "step" : undefined}
                className={`absolute left-0 w-full ${active && item.index === at ? "bg-hud-cyan/10 outline outline-1 -outline-offset-1 outline-hud-cyan/60" : ""}`}
                style={{ transform: `translateY(${item.start}px)` }}
              >
                <Row i={i} />
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}
