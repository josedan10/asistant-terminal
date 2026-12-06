import type { AgentEvent } from "@rook/protocol";
import { cost, tokens } from "./format.ts";
import type { StoredEvent } from "./timeline.ts";

/**
 * Who a line of the conversation belongs to:
 * - `you`: a message you sent;
 * - `agent`: the agent's own words (its replies);
 * - `action`: something the agent did or asked to do (tools, subagents, approvals);
 * - `system`: bookkeeping Rook adds (state changes, usage, errors).
 */
export type Speaker = "you" | "agent" | "action" | "system";

/** How an action went: still running, worked, failed. Approvals and denials use `tone`. */
export type Status = "pending" | "ok" | "failed";
export type Tone = "neutral" | "ok" | "warn" | "fail";

export interface ChatItem {
  /** The event's seq, which stays put as older pages load. */
  key: number;
  ts: number;
  speaker: Speaker;
  /** The small caps tag: YOU, the agent's name, or the action's kind. */
  label: string;
  text: string;
  tone: Tone;
  status?: Status;
}

const item = (
  e: StoredEvent,
  speaker: Speaker,
  label: string,
  text: string,
  tone: Tone = "neutral",
  status?: Status,
): ChatItem => ({ key: e.seq, ts: e.event.ts, speaker, label, text, tone, status });

const words = (s: string) => s.replace(/_/g, " ");

/** One line for an event that is not speech or an action, or `null` for nothing to show. */
function system(e: StoredEvent): ChatItem | null {
  const k = e.event.kind;
  switch (k.type) {
    case "started":
      return item(e, "system", "START", `started in ${k.cwd}${k.model ? ` (${k.model})` : ""}`);
    case "state":
      return item(e, "system", "STATE", words(k.state));
    case "progress":
      return k.step ? item(e, "system", "STEP", k.step) : null;
    case "usage":
      return item(
        e,
        "system",
        "USAGE",
        `${k.model ?? "usage"}: ${tokens(k.inputTokens)} in · ${tokens(k.outputTokens)} out · ${cost(
          {
            costUsd: k.costUsd ?? 0,
            costEstimatedUsd: 0,
            unpricedTurns: k.costUsd === undefined ? 1 : 0,
          },
        )}`,
      );
    case "error":
      return item(e, "system", "ERROR", k.message, "fail");
    case "finished":
      return item(e, "system", "DONE", k.summary ?? "finished", "ok");
    default:
      return null;
  }
}

/**
 * The conversation as a reader wants it. Each tool call becomes one action line that carries its
 * outcome, so its result is not a second line; plan readings are not shown (they have a panel).
 */
export function toItems(events: StoredEvent[]): ChatItem[] {
  const results = new Map<string, boolean>();
  for (const e of events) {
    const k = e.event.kind;
    if (k.type === "tool_result") results.set(k.id, k.ok);
  }
  const calls = new Set<string>();
  for (const e of events) {
    const k = e.event.kind;
    if (k.type === "tool_call") calls.add(k.id);
  }
  const out: ChatItem[] = [];
  for (const e of events) {
    const k: AgentEvent["kind"] = e.event.kind;
    const agent = e.event.agent.toUpperCase();
    switch (k.type) {
      case "message":
        if (k.role === "user" && e.event.parentId) {
          // A subagent's prompt: written by the agent that spawned it, not by you.
          out.push(item(e, "action", "TASK", k.text));
        } else {
          out.push(
            k.role === "user" ? item(e, "you", "YOU", k.text) : item(e, "agent", agent, k.text),
          );
        }
        break;
      case "tool_call": {
        const ok = results.get(k.id);
        const status: Status = ok === undefined ? "pending" : ok ? "ok" : "failed";
        out.push(
          item(e, "action", k.name, k.summary ?? "", ok === false ? "fail" : "neutral", status),
        );
        break;
      }
      case "tool_result":
        // Shown on its call; a result whose call is on another page still gets a line.
        if (!calls.has(k.id))
          out.push(
            item(e, "action", "RESULT", k.ok ? "tool ok" : "tool failed", k.ok ? "ok" : "fail"),
          );
        break;
      case "subagent_spawned":
        out.push(item(e, "action", "SUBAGENT", k.task));
        break;
      case "approval_request":
        out.push(
          item(e, "action", "APPROVAL", `${k.action}${k.risk ? ` (${k.risk} risk)` : ""}`, "warn"),
        );
        break;
      case "approval_resolved":
        out.push(
          item(
            e,
            "action",
            k.allowed ? "ALLOWED" : "DENIED",
            `by ${words(k.by)}`,
            k.allowed ? "ok" : "warn",
          ),
        );
        break;
      case "permission_denied":
        out.push(item(e, "action", `DENIED · ${k.tool}`, k.message, "warn"));
        break;
      default: {
        const s = system(e);
        if (s) out.push(s);
      }
    }
  }
  return out;
}

/** Only the lines said by these speakers, so one event list can feed a chat and a details pane. */
export function filterSpeakers(items: ChatItem[], speakers: readonly Speaker[]): ChatItem[] {
  return items.filter((i) => speakers.includes(i.speaker));
}
