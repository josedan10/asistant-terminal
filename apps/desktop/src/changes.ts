import { invoke } from "@tauri-apps/api/core";

/** What the patch is compared with: the worktree's start, the folder's HEAD, or nothing yet. */
export type Against = "start" | "head" | "empty";

/** `sessions.changes`: a read-only patch of the session's folder. */
export interface Changes {
  git: boolean;
  against: Against;
  base: string | null;
  patch: string;
  truncated: boolean;
  untrackedSkipped: number;
}

export interface DiffLine {
  kind: "add" | "del" | "ctx" | "note";
  text: string;
  /** Line number on the old side (deleted and context lines). */
  old?: number;
  /** Line number on the new side (added and context lines). */
  new?: number;
}

export interface Hunk {
  header: string;
  lines: DiffLine[];
}

export interface FileDiff {
  path: string;
  /** The name before a rename. */
  from?: string;
  status: "added" | "deleted" | "modified" | "renamed";
  binary: boolean;
  additions: number;
  deletions: number;
  hunks: Hunk[];
}

export interface ChangesApi {
  load(sessionId: string): Promise<Changes>;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** The daemon's reply, checked field by field; anything malformed reads as "no changes". */
export function parseChanges(raw: unknown): Changes {
  const empty: Changes = {
    git: false,
    against: "head",
    base: null,
    patch: "",
    truncated: false,
    untrackedSkipped: 0,
  };
  if (!isObj(raw)) return empty;
  const against = raw.against;
  return {
    git: raw.git === true,
    against: against === "start" || against === "empty" ? against : "head",
    base: typeof raw.base === "string" ? raw.base : null,
    patch: typeof raw.patch === "string" ? raw.patch : "",
    truncated: raw.truncated === true,
    untrackedSkipped:
      typeof raw.untrackedSkipped === "number" && raw.untrackedSkipped > 0
        ? raw.untrackedSkipped
        : 0,
  };
}

export const tauriChanges: ChangesApi = {
  async load(sessionId) {
    return parseChanges(await invoke("session_changes", { sessionId }));
  },
};

/** `a/x b/x` from a `diff --git` line; quoted names are kept as git printed them. */
function namesOf(line: string): { a: string; b: string } {
  const rest = line.slice("diff --git ".length);
  const m = /^a\/(.*) b\/(.*)$/.exec(rest);
  if (m?.[1] !== undefined && m[2] !== undefined) return { a: m[1], b: m[2] };
  return { a: rest, b: rest };
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/** A unified patch (`git diff` output) as files, hunks and numbered lines. */
export function parsePatch(patch: string): FileDiff[] {
  const files: FileDiff[] = [];
  let file: FileDiff | null = null;
  let hunk: Hunk | null = null;
  let oldNo = 0;
  let newNo = 0;
  const lines = patch.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  for (const line of lines) {
    if (line.startsWith("diff --git ")) {
      const { a, b } = namesOf(line);
      file = {
        path: b,
        status: "modified",
        binary: false,
        additions: 0,
        deletions: 0,
        hunks: [],
      };
      if (a !== b) {
        file.from = a;
        file.status = "renamed";
      }
      files.push(file);
      hunk = null;
      continue;
    }
    if (!file) continue;
    if (!hunk) {
      if (line.startsWith("new file mode")) file.status = "added";
      else if (line.startsWith("deleted file mode")) file.status = "deleted";
      else if (line.startsWith("rename from ")) {
        file.from = line.slice("rename from ".length);
        file.status = "renamed";
      } else if (line.startsWith("rename to ")) file.path = line.slice("rename to ".length);
      else if (line.startsWith("Binary files ")) file.binary = true;
    }
    const h = HUNK.exec(line);
    if (h) {
      oldNo = Number(h[1]);
      newNo = Number(h[2]);
      hunk = { header: line, lines: [] };
      file.hunks.push(hunk);
      continue;
    }
    if (!hunk) continue;
    if (line.startsWith("+")) {
      hunk.lines.push({ kind: "add", text: line.slice(1), new: newNo++ });
      file.additions++;
    } else if (line.startsWith("-")) {
      hunk.lines.push({ kind: "del", text: line.slice(1), old: oldNo++ });
      file.deletions++;
    } else if (line.startsWith(" ")) {
      hunk.lines.push({ kind: "ctx", text: line.slice(1), old: oldNo++, new: newNo++ });
    } else if (line.startsWith("\\")) {
      hunk.lines.push({ kind: "note", text: line.slice(1).trim() });
    }
  }
  return files;
}

/** One line saying what the diff is compared with. */
export function describeBase(c: Changes): string {
  if (c.against === "start") return `Since this worktree started (${c.base ?? "?"})`;
  if (c.against === "empty") return "Everything (the repository has no commit yet)";
  return `Uncommitted changes against ${c.base ?? "HEAD"}`;
}
