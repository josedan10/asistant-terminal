import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { type CheckResult, result } from "./result.ts";

/**
 * Role profiles: which agent/model plays each workflow role, with ordered fallbacks.
 * The config lives in `config/agent-roles.json`; `docs/AGENT_ROLES.md` explains it.
 * `resolveRoles` is the reference behaviour that rookd's orchestrator implements later.
 */

export const ROLES = ["orchestrator", "planner", "coder", "tester", "reviewer"] as const;
export type Role = (typeof ROLES)[number];

/** Cloud agents only. Local models are reserved for RAG, never for workflow roles. */
const ALLOWED_AGENTS = ["claude", "codex", "cursor", "gemini", "antigravity", "grok"];
/** Agents dropped from the workflow for now (Junie: omitted 2026-11-29). */
const OMITTED_AGENTS = ["junie"];
const RAG_ONLY_AGENTS = ["local", "generic"];
const EFFORTS = ["low", "medium", "high"];
const WINDOWS = ["fiveHour", "weekly"] as const;
type Window = (typeof WINDOWS)[number];

const VENDOR: Record<string, string> = {
  claude: "anthropic",
  codex: "openai",
  grok: "xai",
  gemini: "google",
  antigravity: "google",
  junie: "jetbrains",
  cursor: "cursor",
};

export interface Candidate {
  agent: string;
  model?: string;
  effort?: string;
  /** Only eligible when the task carries one of these tags (e.g. "hard", "security"). */
  forTags?: string[];
}

export interface RoleSpec {
  candidates: Candidate[];
  /** How many candidates run side by side (default 1). */
  parallel?: number;
}

export interface Profile {
  description: string;
  roles: Record<Role, RoleSpec>;
}

export interface AutoSwitch {
  when: { tag: string } | { agent: string; window: Window; atLeast: number };
  profile: string;
}

export interface RolesConfig {
  version: number;
  defaultProfile: string;
  switchAtUtilization: number;
  autoSwitch: AutoSwitch[];
  profiles: Record<string, Profile>;
}

/** Plan-window utilization (0–1) per agent subscription. Missing = not exposed by that agent. */
export type Usage = Record<string, Partial<Record<Window, number>>>;

export interface Assignment {
  picks: Candidate[];
  /** True when at least one pick is not the role's first eligible candidate. */
  fallback: boolean;
  /** True when fewer candidates than `parallel` are available. */
  exhausted: boolean;
}

export interface Resolution {
  profile: string;
  reason: string;
  roles: Record<Role, Assignment>;
}

export const vendorOf = (c: Candidate): string => VENDOR[c.agent] ?? c.agent;
const key = (c: Candidate) => `${c.agent}/${c.model ?? "default"}`;
const parallelOf = (spec: RoleSpec) => spec.parallel ?? 1;

export function validateRoles(cfg: RolesConfig): string[] {
  const v: string[] = [];
  if (cfg.version !== 1) v.push(`version must be 1 (got ${cfg.version})`);
  if (!cfg.profiles?.[cfg.defaultProfile]) {
    v.push(`defaultProfile "${cfg.defaultProfile}" is not a defined profile`);
  }
  if (!(cfg.switchAtUtilization > 0 && cfg.switchAtUtilization <= 1)) {
    v.push(`switchAtUtilization must be in (0, 1] (got ${cfg.switchAtUtilization})`);
  }
  for (const [i, rule] of (cfg.autoSwitch ?? []).entries()) {
    if (!cfg.profiles?.[rule.profile]) {
      v.push(`autoSwitch[${i}] targets unknown profile "${rule.profile}"`);
    }
    if ("agent" in rule.when) {
      const { agent, window, atLeast } = rule.when;
      if (!ALLOWED_AGENTS.includes(agent)) v.push(`autoSwitch[${i}] unknown agent "${agent}"`);
      if (!WINDOWS.includes(window)) v.push(`autoSwitch[${i}] unknown window "${window}"`);
      if (!(atLeast > 0 && atLeast <= 1)) v.push(`autoSwitch[${i}] atLeast must be in (0, 1]`);
    }
  }

  for (const [name, profile] of Object.entries(cfg.profiles ?? {})) {
    const roles = Object.keys(profile.roles ?? {});
    for (const role of ROLES) {
      if (!roles.includes(role)) v.push(`${name}: missing role "${role}"`);
    }
    for (const role of roles) {
      if (!(ROLES as readonly string[]).includes(role)) v.push(`${name}: unknown role "${role}"`);
    }
    for (const role of ROLES) {
      const spec = profile.roles?.[role];
      if (!spec) continue;
      const where = `${name}.${role}`;
      const parallel = parallelOf(spec);
      if (!Number.isInteger(parallel) || parallel < 1) {
        v.push(`${where}: parallel must be a positive integer`);
      }
      const seen = new Set<string>();
      for (const c of spec.candidates ?? []) {
        if (RAG_ONLY_AGENTS.includes(c.agent)) {
          v.push(
            `${where}: "${c.agent}" is reserved for local RAG and cannot take a workflow role`,
          );
        } else if (OMITTED_AGENTS.includes(c.agent)) {
          v.push(`${where}: "${c.agent}" is omitted for now and cannot take a workflow role`);
        } else if (!ALLOWED_AGENTS.includes(c.agent)) {
          v.push(`${where}: unknown agent "${c.agent}"`);
        }
        if (c.effort !== undefined && !EFFORTS.includes(c.effort)) {
          v.push(`${where}: unknown effort "${c.effort}"`);
        }
        if (c.forTags !== undefined && c.forTags.length === 0) {
          v.push(`${where}: forTags must not be empty`);
        }
        if (seen.has(key(c)) && !c.forTags) v.push(`${where}: duplicate candidate ${key(c)}`);
        seen.add(key(c));
      }
      // Untagged candidates are the ones always eligible: need the primaries plus a fallback.
      const always = (spec.candidates ?? []).filter((c) => !c.forTags);
      if (always.length < parallel + 1) {
        v.push(`${where}: needs ${parallel + 1} untagged candidates (primary + fallback)`);
      }
    }

    // The reviewer must never share a vendor with whoever wrote the code.
    const coder = profile.roles?.coder;
    const reviewer = profile.roles?.reviewer;
    if (coder && reviewer) {
      const need = parallelOf(reviewer) + 1;
      for (const c of coder.candidates ?? []) {
        const others = (reviewer.candidates ?? []).filter(
          (r) => !r.forTags && vendorOf(r) !== vendorOf(c),
        );
        if (others.length < need) {
          v.push(
            `${name}: reviewer needs ${need} untagged candidates from a vendor other than ${vendorOf(c)} (coder ${key(c)})`,
          );
        }
      }
    }
  }
  return v;
}

function exhaustedAgent(agent: string, usage: Usage, limit: number): boolean {
  const w = usage[agent];
  return !!w && WINDOWS.some((k) => (w[k] ?? 0) >= limit);
}

export function selectProfile(
  cfg: RolesConfig,
  opts: { profile?: string; tags?: string[]; usage?: Usage },
): { profile: string; reason: string } {
  if (opts.profile) {
    if (!cfg.profiles[opts.profile]) throw new Error(`unknown profile "${opts.profile}"`);
    return { profile: opts.profile, reason: "explicit" };
  }
  const tags = opts.tags ?? [];
  const usage = opts.usage ?? {};
  for (const rule of cfg.autoSwitch) {
    const w = rule.when;
    if ("tag" in w && tags.includes(w.tag)) {
      return { profile: rule.profile, reason: `task tagged "${w.tag}"` };
    }
    if ("agent" in w && (usage[w.agent]?.[w.window] ?? 0) >= w.atLeast) {
      return {
        profile: rule.profile,
        reason: `${w.agent} ${w.window} usage ≥ ${Math.round(w.atLeast * 100)}%`,
      };
    }
  }
  return { profile: cfg.defaultProfile, reason: "default" };
}

/** Pick the agent(s) for every role: profile → eligible candidates → skip exhausted ones. */
export function resolveRoles(
  cfg: RolesConfig,
  opts: { profile?: string; tags?: string[]; usage?: Usage } = {},
): Resolution {
  const { profile, reason } = selectProfile(cfg, opts);
  const chosen = cfg.profiles[profile];
  if (!chosen) throw new Error(`unknown profile "${profile}"`);
  const tags = opts.tags ?? [];
  const usage = opts.usage ?? {};
  const roles = {} as Record<Role, Assignment>;
  let coderVendors: string[] = [];

  for (const role of ROLES) {
    const spec = chosen.roles[role];
    const want = parallelOf(spec);
    const eligible = spec.candidates
      .filter((c) => !c.forTags || c.forTags.some((t) => tags.includes(t)))
      .filter((c) => role !== "reviewer" || !coderVendors.includes(vendorOf(c)));
    const picks = eligible
      .filter((c) => !exhaustedAgent(c.agent, usage, cfg.switchAtUtilization))
      .slice(0, want);
    roles[role] = {
      picks,
      fallback: picks.some((p, i) => p !== eligible[i]),
      exhausted: picks.length < want,
    };
    if (role === "coder") coderVendors = picks.map(vendorOf);
  }
  return { profile, reason, roles };
}

export function checkAgentRoles(root: string): CheckResult {
  const path = resolve(root, "config/agent-roles.json");
  let cfg: RolesConfig;
  try {
    cfg = JSON.parse(readFileSync(path, "utf8"));
  } catch (e) {
    return result([`config/agent-roles.json: ${(e as Error).message}`]);
  }
  return result(validateRoles(cfg).map((m) => `agent-roles: ${m}`));
}
