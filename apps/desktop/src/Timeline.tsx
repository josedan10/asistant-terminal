import type { AgentEvent } from "@rook/protocol";
import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useEffect, useRef } from "react";
import { cost, tokens } from "./format.ts";
import { type FetchPage, type StoredEvent, useTimeline } from "./timeline.ts";

const time = (ts: number) => new Date(ts).toLocaleTimeString([], { hour12: false });

/** One line of text per event kind; plan readings stay in the plans panel. */
export function describe(e: AgentEvent): { tone: string; text: string } | null {
  const k = e.kind;
  switch (k.type) {
    case "started":
      return {
        tone: "text-neutral-400",
        text: `started in ${k.cwd}${k.model ? ` (${k.model})` : ""}`,
      };
    case "state":
      return { tone: "text-neutral-500", text: `state → ${k.state.replace("_", " ")}` };
    case "message":
      return { tone: k.role === "user" ? "text-violet-300" : "text-neutral-100", text: k.text };
    case "tool_call":
      return { tone: "text-sky-300", text: `${k.name}${k.summary ? `: ${k.summary}` : ""}` };
    case "tool_result":
      return {
        tone: k.ok ? "text-emerald-400" : "text-red-400",
        text: k.ok ? "✓ tool ok" : "✗ tool failed",
      };
    case "approval_request":
      return {
        tone: "text-amber-300",
        text: `needs approval: ${k.action}${k.risk ? ` (${k.risk} risk)` : ""}`,
      };
    case "approval_resolved":
      return {
        tone: k.allowed ? "text-emerald-400" : "text-amber-400",
        text: `${k.allowed ? "allowed" : "denied"} by ${k.by.replace("_", " ")}`,
      };
    case "permission_denied":
      return { tone: "text-amber-400", text: `${k.tool} denied: ${k.message}` };
    case "subagent_spawned":
      return { tone: "text-violet-300", text: `subagent: ${k.task}` };
    case "progress":
      return k.step ? { tone: "text-neutral-400", text: k.step } : null;
    case "usage":
      return {
        tone: "text-neutral-500",
        text: `${k.model ?? "usage"}: ${tokens(k.inputTokens)} in · ${tokens(k.outputTokens)} out · ${cost(
          {
            costUsd: k.costUsd ?? 0,
            costEstimatedUsd: 0,
            unpricedTurns: k.costUsd === undefined ? 1 : 0,
          },
        )}`,
      };
    case "error":
      return { tone: "text-red-400", text: k.message };
    case "finished":
      return { tone: "text-emerald-300", text: k.summary ? `finished: ${k.summary}` : "finished" };
    case "plan":
      return null;
  }
}

const Row = memo(function Row({ e }: { e: StoredEvent }) {
  const d = describe(e.event);
  if (!d) return null;
  return (
    <div className="flex gap-2 py-0.5 text-xs">
      <span className="shrink-0 font-mono text-neutral-600">{time(e.event.ts)}</span>
      <span className={`whitespace-pre-wrap break-words ${d.tone}`}>{d.text}</span>
    </div>
  );
});

/** A session's events, newest at the bottom; older pages load on request. */
export function Timeline({
  sessionId,
  live,
  fetcher,
}: {
  sessionId: string;
  live: boolean;
  fetcher?: FetchPage;
}) {
  const t = useTimeline(sessionId, live, fetcher);
  const rows = t.events.filter((e) => describe(e.event) !== null);
  const scroller = useRef<HTMLDivElement>(null);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => 22,
    getItemKey: (i) => rows[i]?.seq ?? i,
    overscan: 10,
  });
  const lastSeq = rows.at(-1)?.seq;
  const stick = useRef(true);
  // Follow new events only while the reader is at the bottom (one scroll per change).
  useEffect(() => {
    if (lastSeq !== undefined && stick.current)
      virtual.scrollToIndex(rows.length - 1, { align: "end" });
  }, [lastSeq, rows.length, virtual]);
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
          className="mb-1 self-start rounded bg-neutral-800 px-2 py-0.5 text-xs text-neutral-300 disabled:opacity-50"
        >
          Load older events
        </button>
      )}
      {t.error && (
        <p role="alert" className="text-xs text-red-400">
          {t.error}
        </p>
      )}
      {!t.loading && rows.length === 0 && !t.error && (
        <p className="text-xs text-neutral-500">No events yet.</p>
      )}
      <div ref={scroller} onScroll={onScroll} className="min-h-0 flex-1 overflow-auto">
        <ul
          aria-label="timeline"
          className="relative w-full"
          style={{ height: virtual.getTotalSize() }}
        >
          {virtual.getVirtualItems().map((item) => {
            const e = rows[item.index];
            if (!e) return null;
            return (
              <li
                key={item.key}
                data-index={item.index}
                ref={virtual.measureElement}
                className="absolute left-0 w-full"
                style={{ transform: `translateY(${item.start}px)` }}
              >
                <Row e={e} />
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}
