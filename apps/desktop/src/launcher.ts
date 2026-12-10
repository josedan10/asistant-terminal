import { invoke } from "@tauri-apps/api/core";
import { base64Of, type PromptImage } from "./promptImages.ts";

export type AdapterId = "claude" | "codex" | "grok" | "antigravity";

export const ADAPTERS: { id: AdapterId; label: string; takesModel: boolean }[] = [
  { id: "claude", label: "Claude Code", takesModel: true },
  { id: "codex", label: "Codex", takesModel: true },
  { id: "grok", label: "Grok", takesModel: false },
  // Antigravity runs Gemini models (and Claude) for personal Google accounts.
  { id: "antigravity", label: "Antigravity (Gemini)", takesModel: true },
];

export interface LaunchInput {
  adapter: AdapterId;
  prompt: string;
  dir: string;
  model: string;
  worktree: boolean;
  base: string;
  /** Assisted: the person works in a terminal of their own and the agent only reads and suggests. */
  assisted: boolean;
  /** Pasted or dropped images; they are saved in the session's folder and named in the prompt. */
  images?: PromptImage[];
  /** Claude Code's `Co-Authored-By` trailer on its commits; absent means on. */
  coauthor?: boolean;
}

export interface Worktree {
  id: string;
  repo: string;
  path: string;
  branch: string;
  exists: boolean;
  dirty: boolean;
}

export interface ModelOption {
  id: string;
  label: string;
  source: "builtin" | "recent" | "custom";
}

/** The dropdown's choices per agent. Grok picks its own model, so it never has any. */
export type Models = Record<AdapterId, ModelOption[]>;

export const NO_MODELS: Models = { claude: [], codex: [], grok: [], antigravity: [] };

export interface LauncherApi {
  models(): Promise<Models>;
  launch(input: LaunchInput): Promise<{ sessionId: string; worktreeId?: string }>;
  /** A login shell in `cwd`; resolves to the new session's id. */
  terminal(cwd: string): Promise<string>;
  worktrees(): Promise<Worktree[]>;
  remove(id: string, force: boolean): Promise<void>;
  /**
   * Browse the computer for a folder with the system picker, opening at `start` when it exists.
   * Resolves to the chosen absolute path, or null when the person cancels.
   */
  pickFolder?(start: string): Promise<string | null>;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

export function parseWorktrees(raw: unknown): Worktree[] {
  const list = isObj(raw) && Array.isArray(raw.worktrees) ? raw.worktrees : [];
  return list.flatMap((w) =>
    isObj(w) &&
    typeof w.id === "string" &&
    typeof w.path === "string" &&
    typeof w.branch === "string"
      ? [
          {
            id: w.id,
            repo: typeof w.repo === "string" ? w.repo : "",
            path: w.path,
            branch: w.branch,
            exists: w.exists !== false,
            dirty: w.dirty === true,
          },
        ]
      : [],
  );
}

const SOURCES = new Set(["builtin", "recent", "custom"]);

/** `models.list` reply -> choices; malformed entries are dropped, never trusted. */
export function parseModels(raw: unknown): Models {
  const out: Models = { claude: [], codex: [], grok: [], antigravity: [] };
  if (!isObj(raw)) return out;
  for (const agent of ["claude", "codex", "grok", "antigravity"] as const) {
    const list = raw[agent];
    if (!Array.isArray(list)) continue;
    for (const m of list) {
      if (
        isObj(m) &&
        typeof m.id === "string" &&
        MODEL_ID.test(m.id) &&
        typeof m.source === "string" &&
        SOURCES.has(m.source)
      ) {
        out[agent].push({
          id: m.id,
          label: typeof m.label === "string" && m.label ? m.label : m.id,
          source: m.source as ModelOption["source"],
        });
      }
    }
  }
  return out;
}

export const tauriLauncher: LauncherApi = {
  async models() {
    return parseModels(await invoke("models_list"));
  },
  async launch(input) {
    const r = await invoke<{ sessionId?: unknown; worktreeId?: unknown }>("session_launch", {
      launch: {
        adapter: input.adapter,
        prompt: input.prompt,
        dir: input.dir,
        model: input.model || null,
        worktree: input.worktree,
        base: input.base || null,
        // Every agent the launcher offers stays open between turns so it can be replied to.
        conversation: true,
        assisted: input.assisted,
        images: (input.images ?? []).map((i) => base64Of(i.dataUrl)),
        // Sent only when switched off: on is the daemon's default, and a daemon built before the
        // setting refuses the field.
        coauthor: input.coauthor === false ? false : null,
      },
    });
    if (typeof r?.sessionId !== "string") throw new Error("the daemon did not return a session id");
    return {
      sessionId: r.sessionId,
      worktreeId: typeof r.worktreeId === "string" ? r.worktreeId : undefined,
    };
  },
  async terminal(cwd) {
    const r = await invoke<{ sessionId?: unknown }>("terminal_start", { cwd });
    if (typeof r?.sessionId !== "string") throw new Error("the daemon did not return a session id");
    return r.sessionId;
  },
  async worktrees() {
    return parseWorktrees(await invoke("worktrees_list"));
  },
  async remove(id, force) {
    await invoke("worktree_remove", { id, force });
  },
  async pickFolder(start) {
    const r = await invoke<unknown>("folder_pick", { start: start.trim() || null });
    return typeof r === "string" && r !== "" ? r : null;
  },
};

/** A model id the daemon accepts: letters, digits and `._-[]`, not starting with `-`. */
export const MODEL_ID = /^[A-Za-z0-9._[\]][A-Za-z0-9._\-[\]]{0,99}$/;

/** Why `input` can't be launched yet, or null. Mirrors what the daemon would refuse. */
export function problem(input: LaunchInput): string | null {
  if (!input.dir.trim().startsWith("/") && !/^[A-Za-z]:[\\/]/.test(input.dir.trim()))
    return "Project directory must be an absolute path.";
  if (!input.prompt.trim() && !input.images?.length) return "Write a prompt.";
  if (input.prompt.trim().startsWith("-")) return "The prompt must not start with '-'.";
  if (input.model.trim() && !MODEL_ID.test(input.model.trim()))
    return "A model id has only letters, digits and . _ - [ ] and does not start with '-'.";
  return null;
}

const RECENT_KEY = "rook.launcher.dir";

/** The last project directory used (best effort: storage can be unavailable). */
export function loadDir(storage: Pick<Storage, "getItem"> = localStorage): string {
  try {
    return storage.getItem(RECENT_KEY) ?? "";
  } catch {
    return "";
  }
}

export function saveDir(dir: string, storage: Pick<Storage, "setItem"> = localStorage): void {
  try {
    storage.setItem(RECENT_KEY, dir);
  } catch {
    /* a remembered folder is a convenience only */
  }
}
