import { invoke } from "@tauri-apps/api/core";

/** The roles a team runs, in order. The orchestrator is Rook itself and has no stage. */
export const STAGE_ROLES = ["planner", "coder", "tester", "reviewer"] as const;
export type StageRole = (typeof STAGE_ROLES)[number];
export type TeamStatus = "running" | "done" | "failed" | "stopped" | "deferred";
export type RoleSource = "routed" | "chosen" | "unrouted";

/** Agents a stage can run on today (the ones with a structured adapter). */
export const STAGE_AGENTS = ["claude", "codex", "grok"] as const;

export interface RoleLine {
  role: StageRole;
  agent: string | null;
  model: string | null;
  source: RoleSource;
  reason: string | null;
}

export interface Stage {
  role: StageRole;
  agent: string;
  model: string | null;
  sessionId: string | null;
  /** Why the stage failed or stopped, when the daemon says. */
  detail: string | null;
  state: "running" | "done" | "failed" | "stopped";
}

export interface Team {
  id: string;
  goal: string;
  profile: string;
  reason: string;
  status: TeamStatus;
  detail: string | null;
  worktree: string;
  stages: Stage[];
  roles: RoleLine[];
}

export interface TeamsApi {
  list(): Promise<Team[]>;
  start(goal: string, cwd: string): Promise<Team>;
  /** Choose who takes a role (`agent: null` goes back to the routed choice). */
  setRole(
    teamId: string,
    role: StageRole,
    agent: string | null,
    model: string | null,
  ): Promise<Team>;
  stop(teamId: string): Promise<Team>;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const isStageRole = (v: unknown): v is StageRole =>
  typeof v === "string" && (STAGE_ROLES as readonly string[]).includes(v);
const TEAM_STATUS = new Set<string>(["running", "done", "failed", "stopped", "deferred"]);
const SOURCES = new Set<string>(["routed", "chosen", "unrouted"]);

function parseRole(raw: unknown): RoleLine | null {
  if (!isObj(raw) || !isStageRole(raw.role) || !SOURCES.has(String(raw.source))) return null;
  return {
    role: raw.role,
    agent: typeof raw.agent === "string" ? raw.agent : null,
    model: typeof raw.model === "string" ? raw.model : null,
    source: raw.source as RoleSource,
    reason: typeof raw.reason === "string" ? raw.reason : null,
  };
}

function parseStage(raw: unknown): Stage | null {
  if (!isObj(raw) || !isStageRole(raw.role) || typeof raw.agent !== "string") return null;
  const state = String(raw.state);
  if (!["running", "done", "failed", "stopped"].includes(state)) return null;
  return {
    role: raw.role,
    agent: raw.agent,
    model: typeof raw.model === "string" ? raw.model : null,
    sessionId: typeof raw.sessionId === "string" ? raw.sessionId : null,
    detail: typeof raw.detail === "string" ? raw.detail : null,
    state: state as Stage["state"],
  };
}

/** One team from the daemon, or `null` when it is not shaped like one. */
export function parseTeam(raw: unknown): Team | null {
  if (!isObj(raw)) return null;
  if (typeof raw.id !== "string" || typeof raw.goal !== "string") return null;
  if (typeof raw.status !== "string" || !TEAM_STATUS.has(raw.status)) return null;
  if (!Array.isArray(raw.roles) || !Array.isArray(raw.stages)) return null;
  return {
    id: raw.id,
    goal: raw.goal,
    profile: typeof raw.profile === "string" ? raw.profile : "",
    reason: typeof raw.reason === "string" ? raw.reason : "",
    status: raw.status as TeamStatus,
    detail: typeof raw.detail === "string" ? raw.detail : null,
    worktree: typeof raw.worktree === "string" ? raw.worktree : "",
    stages: raw.stages.flatMap((s) => {
      const stage = parseStage(s);
      return stage ? [stage] : [];
    }),
    roles: raw.roles.flatMap((r) => {
      const line = parseRole(r);
      return line ? [line] : [];
    }),
  };
}

export function parseTeams(raw: unknown): Team[] {
  return Array.isArray(raw)
    ? raw.flatMap((t) => {
        const team = parseTeam(t);
        return team ? [team] : [];
      })
    : [];
}

function teamOrThrow(raw: unknown): Team {
  const team = parseTeam(raw);
  if (!team) throw new Error("the daemon did not return a team");
  return team;
}

export const tauriTeams: TeamsApi = {
  async list() {
    return parseTeams(await invoke("teams_list"));
  },
  async start(goal, cwd) {
    return teamOrThrow(await invoke("teams_start", { goal, cwd }));
  },
  async setRole(teamId, role, agent, model) {
    return teamOrThrow(await invoke("teams_set_role", { teamId, role, agent, model }));
  },
  async stop(teamId) {
    return teamOrThrow(await invoke("teams_stop", { teamId }));
  },
};
