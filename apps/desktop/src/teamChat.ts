import { useEffect, useRef, useState } from "react";
import { type ChatItem, toItems } from "./chat.ts";
import { STAGE_ROLES, type Stage, type Step, type Team } from "./teams.ts";
import { type FetchPage, fetchPage, LIVE_EVERY_MS, merge, type StoredEvent } from "./timeline.ts";

/** One line of a team's conversation. `ts` is 0 when the time is not known (a person's goal). */
export type TeamLine = Omit<ChatItem, "key"> & { key: string };

/** The most pages read for one stage's history: its replies are few, its tool calls many. */
export const MAX_PAGES = 20;

const upper = (s: string) => s.toUpperCase();
const names = (steps: Step[]) => {
  const n = steps.map((s) => `the ${s.role}`);
  return n.length > 1 ? `${n.slice(0, -1).join(", ")} and ${n.at(-1)}` : (n[0] ?? "");
};

/**
 * The orchestrator's reply, `{"steps":[{role, task}]}`, as a list a person reads; `null` when it
 * is not a plan (the raw reply is shown instead).
 */
export function describePlan(text: string): string | null {
  const from = text.indexOf("{");
  const to = text.lastIndexOf("}");
  if (from < 0 || to < from) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text.slice(from, to + 1));
  } catch {
    return null;
  }
  const steps = (parsed as { steps?: unknown })?.steps;
  if (!Array.isArray(steps) || steps.length === 0) return null;
  const lines: string[] = [];
  for (const s of steps) {
    const { role, task } = (s ?? {}) as { role?: unknown; task?: unknown };
    if (typeof role !== "string" || typeof task !== "string") return null;
    lines.push(`${lines.length + 1}. **${role}**: ${task}`);
  }
  return `Plan for this round:\n\n${lines.join("\n")}`;
}

/** What one stage's session said: its replies (and, with `actions`, what it did). */
function stageLines(
  team: Team,
  stage: Stage,
  index: number,
  events: readonly StoredEvent[],
  actions: boolean,
): TeamLine[] {
  const label = `${upper(stage.role)} · ${upper(stage.agent)}`;
  const items = toItems([...events]);
  // The session's first user message is the prompt Rook wrote for it; a person's reply to a
  // stage that waits comes after the agent has spoken.
  const firstReply = items.findIndex((i) => i.speaker === "agent");
  const out: TeamLine[] = [];
  for (const [n, i] of items.entries()) {
    const key = `${team.id}:${index}:${i.key}`;
    if (i.speaker === "agent") {
      const plan = stage.role === "orchestrator" ? describePlan(i.text) : null;
      out.push({ ...i, key, label, text: plan ?? i.text });
    } else if (i.speaker === "you" && firstReply >= 0 && n > firstReply) {
      out.push({ ...i, key });
    } else if (i.speaker === "action" && actions) {
      out.push({ ...i, key, label: `${upper(stage.role)} · ${i.label}` });
    }
  }
  const last = events.at(-1)?.event.ts ?? 0;
  const role = stage.role;
  if (stage.state === "running") {
    out.push(sys(`${team.id}:${index}:state`, last, upper(role), `the ${role} is working…`));
  } else if (stage.state === "failed" || stage.state === "stopped") {
    out.push({
      ...sys(
        `${team.id}:${index}:state`,
        last,
        upper(role),
        `the ${role} ${stage.state}${stage.detail ? `: ${stage.detail}` : ""}`,
      ),
      tone: stage.state === "failed" ? "fail" : "warn",
    });
  }
  return out;
}

const sys = (key: string, ts: number, label: string, text: string): TeamLine => ({
  key,
  ts,
  speaker: "system",
  label,
  text,
  tone: "neutral",
});

const you = (key: string, text: string): TeamLine => ({
  key,
  ts: 0,
  speaker: "you",
  label: "YOU",
  text,
  tone: "neutral",
});

/**
 * A team as one conversation, in the order it ran: each round opens with what the person asked,
 * then every session the team started (orchestrator, planner, coder, tester, reviewers, and the
 * revisions) with its replies, labelled with its role and agent. What the orchestrator decided is
 * shown as the plan, and the steps the planner dropped as a note after it.
 */
export function teamLines(
  team: Team,
  events: ReadonlyMap<string, readonly StoredEvent[]>,
  actions = false,
): TeamLine[] {
  const out: TeamLine[] = [];
  const current = team.followUps.length;
  for (let round = 0; round <= current; round++) {
    const goal = round === 0 ? team.goal : team.followUps[round - 1];
    if (goal) out.push(you(`${team.id}:goal:${round}`, goal));
    for (const [index, stage] of team.stages.entries()) {
      if ((stage.round ?? 0) !== round) continue;
      const lines = stage.sessionId ? (events.get(stage.sessionId) ?? []) : [];
      out.push(...stageLines(team, stage, index, lines, actions));
      if (round !== current) continue;
      if (stage.role === "orchestrator" && team.planNote) {
        out.push({ ...sys(`${team.id}:note`, 0, "PLAN", team.planNote), tone: "warn" });
      }
      if (stage.role === "planner" && team.dropped.length > 0 && stage.state !== "running") {
        out.push(
          sys(
            `${team.id}:dropped:${index}`,
            0,
            "PLAN",
            `the planner dropped ${names(team.dropped)}: nothing for them to do`,
          ),
        );
      }
    }
  }
  if (team.status === "done") out.push({ ...sys(`${team.id}:end`, 0, "TEAM", "done"), tone: "ok" });
  if (team.status === "failed")
    out.push({
      ...sys(`${team.id}:end`, 0, "TEAM", `failed${team.detail ? `: ${team.detail}` : ""}`),
      tone: "fail",
    });
  if (team.status === "stopped") out.push({ ...sys(`${team.id}:end`, 0, "TEAM", "stopped") });
  if (team.status === "deferred" && team.detail)
    out.push({ ...sys(`${team.id}:end`, 0, "TEAM", team.detail), tone: "warn" });
  return out;
}

/** The roles of the current round still to run, in order: what a message can still change. */
export function stepsLeft(team: Team): Step[] {
  const round = team.followUps.length;
  return STAGE_ROLES.flatMap((role) => {
    const step = team.steps.find((s) => s.role === role);
    const ran = team.stages.some((s) => s.role === role && (s.round ?? 0) === round);
    return step && !ran ? [step] : [];
  });
}

/** Every page of a session's history, oldest first, up to `MAX_PAGES`. */
async function history(fetcher: FetchPage, id: string): Promise<StoredEvent[]> {
  let events: StoredEvent[] = [];
  let before: number | null = null;
  for (let n = 0; n < MAX_PAGES; n++) {
    const page = await fetcher(id, before);
    events = merge(page.events, events);
    if (page.nextBefore === null) break;
    before = page.nextBefore;
  }
  return events;
}

/**
 * The events of every session a team started. A session is read in full once; while it runs its
 * newest page is read again every `every` ms; once it has ended and been read, it is left alone.
 */
export function useTeamEvents(
  team: Team,
  fetcher: FetchPage = fetchPage,
  every = LIVE_EVERY_MS,
): { events: ReadonlyMap<string, readonly StoredEvent[]>; error: string | null } {
  const [events, setEvents] = useState<ReadonlyMap<string, readonly StoredEvent[]>>(new Map());
  const [error, setError] = useState<string | null>(null);
  const stagesRef = useRef(team.stages);
  stagesRef.current = team.stages;
  // Sessions read in full, and those read after they ended.
  const loaded = useRef(new Set<string>());
  const final = useRef(new Set<string>());
  const sig = team.stages.map((s) => `${s.sessionId}:${s.state}`).join(",");
  const running = team.stages.some((s) => s.state === "running");

  // biome-ignore lint/correctness/useExhaustiveDependencies: `sig` stands for the stages
  useEffect(() => {
    let gone = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      const updates = new Map<string, StoredEvent[]>();
      try {
        for (const s of stagesRef.current) {
          const id = s.sessionId;
          if (!id || final.current.has(id)) continue;
          const ended = s.state !== "running";
          if (!loaded.current.has(id)) {
            updates.set(id, await history(fetcher, id));
            loaded.current.add(id);
          } else {
            updates.set(id, (await fetcher(id, null)).events);
          }
          if (ended) final.current.add(id);
        }
        if (!gone) setError(null);
      } catch (e) {
        if (!gone) setError(String(e));
      }
      if (gone) return;
      if (updates.size > 0)
        setEvents((old) => {
          const next = new Map(old);
          for (const [id, evs] of updates) next.set(id, merge([...(old.get(id) ?? [])], evs));
          return next;
        });
      if (running) timer = setTimeout(() => void tick(), every);
    };
    void tick();
    return () => {
      gone = true;
      if (timer) clearTimeout(timer);
    };
  }, [sig, running, fetcher, every]);

  return { events, error };
}
