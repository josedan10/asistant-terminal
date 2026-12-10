import { invoke } from "@tauri-apps/api/core";

/**
 * The roles a team can run, in order. The orchestrator runs first and decides which of them a
 * goal needs; it is not one of them.
 */
export const STAGE_ROLES = ["planner", "coder", "tester", "reviewer"] as const;
export type StageRole = (typeof STAGE_ROLES)[number];
/** A session a team started: the orchestrator's, or a stage role's. */
export type TeamRole = "orchestrator" | StageRole;
export type TeamStatus = "running" | "done" | "failed" | "stopped" | "deferred";
export type RoleSource = "routed" | "chosen" | "unrouted";
/** Who decided the current round's stages: not yet, the orchestrator, or no one (`every`: the coder alone). */
export type PlannedBy = "pending" | "orchestrator" | "every";

/** Agents a stage can run on today (the ones with a structured adapter). */
export const STAGE_AGENTS = ["claude", "codex", "grok", "antigravity"] as const;

/** Every role a person can choose an agent and model for, in the order they run. */
export const TEAM_ROLES = ["orchestrator", ...STAGE_ROLES] as const;

/** Who a person chose for a role, over the routed candidate. */
export interface RoleChoice {
  role: TeamRole;
  agent: (typeof STAGE_AGENTS)[number];
  model: string | null;
}

/** Who each role would go to right now, when nothing is chosen. */
export type RoutedPlan = Partial<Record<TeamRole, { agent: string; model: string | null }>>;

export interface RoleLine {
  role: StageRole;
  agent: string | null;
  model: string | null;
  source: RoleSource;
  reason: string | null;
}

export interface Stage {
  role: TeamRole;
  agent: string;
  model: string | null;
  sessionId: string | null;
  /** Why the stage failed or stopped, when the daemon says. */
  detail: string | null;
  state: "running" | "done" | "failed" | "stopped";
  /** 0 for the team's goal, then 1, 2… for each follow-up. */
  round: number;
}

/** One step of the current round's plan; `task` is empty when the coder runs without a plan. */
export interface Step {
  role: StageRole;
  task: string;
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
  steps: Step[];
  plannedBy: PlannedBy;
  /** Why the coder alone runs, when the orchestrator could not plan. */
  planNote: string | null;
  /** Steps of the current round the planner found no work for; they do not run. */
  dropped: Step[];
  /** Goals given after the first, oldest first. */
  followUps: string[];
  /** Messages sent while the team works; the orchestrator takes them before the next step. */
  queued: string[];
  /** Unix epoch milliseconds when the team started. */
  createdAt: number;
}

/** The sessions the teams started. The board shows each team once, not these. */
export function teamSessionIds(teams: readonly Team[]): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const t of teams) for (const s of t.stages) if (s.sessionId) ids.add(s.sessionId);
  return ids;
}

/** One line on what a team is doing now: the stage running, else how it ended. */
export function teamSummary(team: Team): string {
  const running = team.stages.filter((s) => s.state === "running").map((s) => s.role);
  const stages = `${team.stages.length} stage${team.stages.length === 1 ? "" : "s"}`;
  if (running.length > 0) return `${stages} · ${[...new Set(running)].join(", ")} running`;
  return stages;
}

/** The round a team is on: 0 for its goal, then one more per follow-up. */
export const currentRound = (team: Team): number => team.followUps.length;

/** The goal the current round works on. */
export const currentGoal = (team: Team): string => team.followUps.at(-1) ?? team.goal;

/** The stage roles the current round runs: the plan once there is one, else every role. */
export function plannedRoles(team: Team): StageRole[] {
  if (team.plannedBy === "pending") return [...STAGE_ROLES];
  return STAGE_ROLES.filter((r) => team.steps.some((s) => s.role === r));
}

/** The task the orchestrator gave a role this round, if any. */
export const taskOf = (team: Team, role: StageRole): string | null =>
  team.steps.find((s) => s.role === role)?.task || null;

/** One box in a team's graph: a session that ran or is running, or a planned step not started. */
export interface GraphNode {
  /** Position in the graph, unique: `${round}:${role}:${n}`. */
  key: string;
  round: number;
  role: TeamRole;
  agent: string | null;
  model: string | null;
  /** `waiting` is a planned step (or the orchestrator, while the team is planning) not started. */
  state: Stage["state"] | "waiting";
  sessionId: string | null;
  task: string | null;
}

/**
 * The team's graph in reading order: each round (its goal, then each follow-up) is a row of the
 * orchestrator, then the stages that ran, then the planned steps still to start. The keys walk
 * this list, so it is the order a person reads and the order the team runs.
 */
export function graphNodes(team: Team): GraphNode[] {
  const nodes: GraphNode[] = [];
  const current = currentRound(team);
  for (let round = 0; round <= current; round++) {
    const ran = team.stages.filter((s) => (s.round ?? 0) === round);
    const onRound = round === current;
    const line = (role: TeamRole) => team.roles.find((l) => l.role === role);
    const at = (role: TeamRole, n: number, node: Omit<GraphNode, "key" | "round" | "role">) => {
      nodes.push({ key: `${round}:${role}:${n}`, round, role, ...node });
    };
    const orchestratorRan = ran.some((s) => s.role === "orchestrator");
    for (const [n, s] of ran.filter((s) => s.role === "orchestrator").entries()) {
      at("orchestrator", n, {
        agent: s.agent,
        model: s.model,
        state: s.state,
        sessionId: s.sessionId,
        task: null,
      });
    }
    if (onRound && !orchestratorRan && team.plannedBy === "pending") {
      const l = line("orchestrator");
      at("orchestrator", 0, {
        agent: l?.agent ?? null,
        model: l?.model ?? null,
        state: "waiting",
        sessionId: null,
        task: null,
      });
    }
    for (const role of STAGE_ROLES) {
      const stages = ran.filter((s) => s.role === role);
      for (const [n, s] of stages.entries()) {
        at(role, n, {
          agent: s.agent,
          model: s.model,
          state: s.state,
          sessionId: s.sessionId,
          task: null,
        });
      }
      const planned =
        onRound && team.plannedBy !== "pending" && team.steps.some((s) => s.role === role);
      if (planned && stages.length === 0) {
        const l = line(role);
        at(role, 0, {
          agent: l?.agent ?? null,
          model: l?.model ?? null,
          state: "waiting",
          sessionId: null,
          task: taskOf(team, role),
        });
      }
    }
  }
  return nodes;
}

export interface TeamsApi {
  list(): Promise<Team[]>;
  /** The routed candidate of each role, to show what "default" means. Starts nothing. */
  plan(): Promise<RoutedPlan>;
  /** `roles` are the ones the person chose; the others are routed. */
  start(goal: string, cwd: string, roles: RoleChoice[]): Promise<Team>;
  /** Choose who takes a role (`agent: null` goes back to the routed choice). */
  setRole(
    teamId: string,
    role: StageRole,
    agent: string | null,
    model: string | null,
  ): Promise<Team>;
  stop(teamId: string): Promise<Team>;
  /**
   * A message to a team, in the same worktree. An ended team starts a new round on it; a working
   * team queues it, and its orchestrator replans before the next step.
   */
  followUp(teamId: string, goal: string): Promise<Team>;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const isStageRole = (v: unknown): v is StageRole =>
  typeof v === "string" && (STAGE_ROLES as readonly string[]).includes(v);
const isTeamRole = (v: unknown): v is TeamRole => v === "orchestrator" || isStageRole(v);
const TEAM_STATUS = new Set<string>(["running", "done", "failed", "stopped", "deferred"]);
const SOURCES = new Set<string>(["routed", "chosen", "unrouted"]);
const PLANNED_BY = new Set<string>(["pending", "orchestrator", "every"]);

function parseStep(raw: unknown): Step | null {
  if (!isObj(raw) || !isStageRole(raw.role) || typeof raw.task !== "string") return null;
  return { role: raw.role, task: raw.task };
}

const parseSteps = (raw: unknown): Step[] =>
  Array.isArray(raw)
    ? raw.flatMap((s) => {
        const step = parseStep(s);
        return step ? [step] : [];
      })
    : [];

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
  if (!isObj(raw) || !isTeamRole(raw.role) || typeof raw.agent !== "string") return null;
  const state = String(raw.state);
  if (!["running", "done", "failed", "stopped"].includes(state)) return null;
  return {
    role: raw.role,
    agent: raw.agent,
    model: typeof raw.model === "string" ? raw.model : null,
    sessionId: typeof raw.sessionId === "string" ? raw.sessionId : null,
    detail: typeof raw.detail === "string" ? raw.detail : null,
    state: state as Stage["state"],
    round: typeof raw.round === "number" && Number.isInteger(raw.round) ? raw.round : 0,
  };
}

const strings = (raw: unknown): string[] =>
  Array.isArray(raw) ? raw.filter((s): s is string => typeof s === "string") : [];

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
    steps: parseSteps(raw.steps),
    plannedBy: PLANNED_BY.has(String(raw.plannedBy)) ? (raw.plannedBy as PlannedBy) : "pending",
    planNote: typeof raw.planNote === "string" ? raw.planNote : null,
    dropped: parseSteps(raw.dropped),
    followUps: strings(raw.followUps),
    queued: strings(raw.queued),
    createdAt: typeof raw.createdAt === "number" ? raw.createdAt : 0,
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

/** `teams.plan` reply -> the first pick of each role; anything malformed is left out. */
export function parsePlan(raw: unknown): RoutedPlan {
  const out: RoutedPlan = {};
  if (!isObj(raw) || !isObj(raw.roles)) return out;
  for (const role of TEAM_ROLES) {
    const assignment = raw.roles[role];
    const pick = isObj(assignment) && Array.isArray(assignment.picks) ? assignment.picks[0] : null;
    if (isObj(pick) && typeof pick.agent === "string") {
      out[role] = { agent: pick.agent, model: typeof pick.model === "string" ? pick.model : null };
    }
  }
  return out;
}

const CHOICES_KEY = "rook.teams.roles";

/** The roles chosen for the last team, which the next one starts from. */
export function loadChoices(storage: Pick<Storage, "getItem"> = localStorage): RoleChoice[] {
  try {
    const raw: unknown = JSON.parse(storage.getItem(CHOICES_KEY) ?? "[]");
    if (!Array.isArray(raw)) return [];
    return TEAM_ROLES.flatMap((role) => {
      const c: unknown = raw.find((x) => isObj(x) && x.role === role);
      const agent = isObj(c) ? STAGE_AGENTS.find((a) => a === c.agent) : undefined;
      if (!isObj(c) || !agent) return [];
      return [{ role, agent, model: typeof c.model === "string" ? c.model : null }];
    });
  } catch {
    return [];
  }
}

export function saveChoices(
  choices: RoleChoice[],
  storage: Pick<Storage, "setItem"> = localStorage,
): void {
  try {
    storage.setItem(CHOICES_KEY, JSON.stringify(choices));
  } catch {
    /* remembered choices are a convenience only */
  }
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
  async plan() {
    return parsePlan(await invoke("teams_plan"));
  },
  async start(goal, cwd, roles) {
    return teamOrThrow(await invoke("teams_start", { goal, cwd, roles }));
  },
  async setRole(teamId, role, agent, model) {
    return teamOrThrow(await invoke("teams_set_role", { teamId, role, agent, model }));
  },
  async stop(teamId) {
    return teamOrThrow(await invoke("teams_stop", { teamId }));
  },
  async followUp(teamId, goal) {
    return teamOrThrow(await invoke("teams_follow_up", { teamId, goal }));
  },
};
