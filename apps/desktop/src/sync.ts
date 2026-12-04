import { invoke } from "@tauri-apps/api/core";

/** What `sync.status` says. Never contains the device token. */
export interface SyncStatus {
  enabled: boolean;
  relayUrl?: string;
  state: "off" | "connecting" | "online" | "offline";
  lastError?: string;
  since: number;
}

/** One remote command the daemon handled, from its own audit log. */
export interface AuditEntry {
  id: number;
  ts: number;
  userId: string;
  commandId: string;
  kind: string;
  target?: string;
  ok: boolean;
  reason?: string;
}

export interface AuditPage {
  entries: AuditEntry[];
  /** Pass as `before` to get the next, older page; absent at the end. */
  nextBefore?: number;
}

/** A folder remote viewers may see, under the name they see. */
export interface Project {
  id: string;
  path: string;
}

export interface ProjectList {
  projects: Project[];
  /** With at least one project, work outside them is not shared. */
  restricts: boolean;
}

export interface SyncApi {
  status(): Promise<SyncStatus>;
  /** The token is handed to the daemon once; it is kept only in the OS keychain. */
  enable(relayUrl: string, token: string): Promise<void>;
  /** Redeems a one-time pairing code; the daemon stores the device token it gets in return. */
  pair(relayUrl: string, code: string): Promise<void>;
  disable(): Promise<void>;
  audit(before?: number): Promise<AuditPage>;
  projects(): Promise<ProjectList>;
  addProject(name: string, path: string): Promise<void>;
  removeProject(name: string): Promise<void>;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const STATES = ["off", "connecting", "online", "offline"];

export function parseStatus(raw: unknown): SyncStatus {
  if (!isObj(raw) || typeof raw.state !== "string" || !STATES.includes(raw.state)) {
    throw new Error("the daemon sent an unexpected sync status");
  }
  return {
    enabled: raw.enabled === true,
    relayUrl: typeof raw.relayUrl === "string" ? raw.relayUrl : undefined,
    state: raw.state as SyncStatus["state"],
    lastError: typeof raw.lastError === "string" ? raw.lastError : undefined,
    since: typeof raw.since === "number" ? raw.since : 0,
  };
}

export function parseAudit(raw: unknown): AuditPage {
  if (!isObj(raw) || !Array.isArray(raw.entries)) return { entries: [] };
  const entries = raw.entries.flatMap((e): AuditEntry[] =>
    isObj(e) &&
    typeof e.id === "number" &&
    typeof e.ts === "number" &&
    typeof e.kind === "string" &&
    typeof e.userId === "string" &&
    typeof e.ok === "boolean"
      ? [
          {
            id: e.id,
            ts: e.ts,
            userId: e.userId,
            commandId: typeof e.commandId === "string" ? e.commandId : "",
            kind: e.kind,
            target: typeof e.target === "string" ? e.target : undefined,
            ok: e.ok,
            reason: typeof e.reason === "string" ? e.reason : undefined,
          },
        ]
      : [],
  );
  return {
    entries,
    nextBefore: typeof raw.nextBefore === "number" ? raw.nextBefore : undefined,
  };
}

export function parseProjects(raw: unknown): ProjectList {
  if (!isObj(raw) || !Array.isArray(raw.projects)) return { projects: [], restricts: false };
  const projects = raw.projects.flatMap((p): Project[] =>
    isObj(p) && typeof p.id === "string" && typeof p.path === "string"
      ? [{ id: p.id, path: p.path }]
      : [],
  );
  return { projects, restricts: projects.length > 0 };
}

export const tauriSync: SyncApi = {
  async status() {
    return parseStatus(await invoke("sync_status"));
  },
  async enable(relayUrl, token) {
    await invoke("sync_enable", { relayUrl, token });
  },
  async pair(relayUrl, code) {
    await invoke("sync_pair", { relayUrl, code });
  },
  async disable() {
    await invoke("sync_disable");
  },
  async audit(before) {
    return parseAudit(await invoke("sync_audit", { before: before ?? null }));
  },
  async projects() {
    return parseProjects(await invoke("projects_list"));
  },
  async addProject(name, path) {
    await invoke("projects_add", { name, path });
  },
  async removeProject(name) {
    await invoke("projects_remove", { name });
  },
};

/** Plain words for the audit's `kind` column. */
export const KIND_LABEL: Record<string, string> = {
  approve: "Approved",
  deny: "Denied",
  stop: "Stopped",
  kill: "Killed",
  stop_all: "Stopped everything",
  unknown: "Refused (invalid)",
};
