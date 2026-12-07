import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

export interface PullRequestInfo {
  number: number;
  url: string;
  title: string;
}

/** One directory, as `directories.status` reports it. */
export interface DirectoryStatus {
  path: string;
  git: boolean;
  branch: string | null;
  detached: boolean;
  changedFiles: number | null;
  changedFilesCapped: boolean;
  pullRequest: PullRequestInfo | null;
  pullRequestChecked: boolean;
  user: string;
}

export type DirectoryPhase = "idle" | "loading" | "ready" | "failed";

export type DirectoryLoader = (paths: string[]) => Promise<DirectoryStatus[]>;

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const httpsUrl = (url: string) =>
  url.startsWith("https://") && url.length <= 300 && !/\s/.test(url);

function pullRequest(v: unknown): PullRequestInfo | null {
  if (!isObj(v) || typeof v.number !== "number" || !Number.isInteger(v.number) || v.number <= 0)
    return null;
  if (typeof v.url !== "string" || !httpsUrl(v.url)) return null;
  if (typeof v.title !== "string" || !v.title.trim()) return null;
  return { number: v.number, url: v.url, title: v.title.trim().slice(0, 120) };
}

/** Drop malformed rows. A bad daemon reply becomes an empty list, never a thrown parse. */
export function parseDirectoryStatus(raw: unknown): DirectoryStatus[] {
  const list = isObj(raw) && Array.isArray(raw.directories) ? raw.directories : [];
  return list.flatMap((row) => {
    if (!isObj(row) || typeof row.path !== "string" || typeof row.git !== "boolean") return [];
    const changed =
      typeof row.changedFiles === "number" && Number.isFinite(row.changedFiles)
        ? Math.max(0, Math.floor(row.changedFiles))
        : null;
    return [
      {
        path: row.path,
        git: row.git,
        branch: typeof row.branch === "string" && row.branch ? row.branch : null,
        detached: row.detached === true,
        changedFiles: row.git ? changed : null,
        changedFilesCapped: row.changedFilesCapped === true,
        pullRequest: pullRequest(row.pullRequest),
        pullRequestChecked: row.pullRequestChecked === true,
        user: typeof row.user === "string" ? row.user : "",
      },
    ];
  });
}

export const tauriDirectories: DirectoryLoader = async (paths) =>
  parseDirectoryStatus(await invoke("directories_status", { paths }));

export function useDirectoryStatuses(
  paths: readonly string[],
  load?: DirectoryLoader,
): { byPath: Map<string, DirectoryStatus>; phase: DirectoryPhase } {
  const key = [...paths].sort().join("\0");
  const [byPath, setByPath] = useState<Map<string, DirectoryStatus>>(() => new Map());
  const [phase, setPhase] = useState<DirectoryPhase>("idle");
  useEffect(() => {
    if (!load || key.length === 0) return;
    const current = key.split("\0");
    let cancel = false;
    const run = (first: boolean) => {
      if (first) setPhase("loading");
      load(current)
        .then((rows) => {
          if (cancel) return;
          setByPath(new Map(rows.map((r) => [r.path, r])));
          setPhase("ready");
        })
        .catch(() => {
          if (cancel) return;
          setPhase("failed");
        });
    };
    run(true);
    const timer = setInterval(() => run(false), 20_000);
    return () => {
      cancel = true;
      clearInterval(timer);
    };
  }, [key, load]);
  return { byPath, phase };
}

function taskPhrase(tasks: readonly string[]): string {
  const clean = tasks.map((t) => t.trim()).filter(Boolean);
  const shown = clean.slice(0, 3);
  if (shown.length === 0) return "no related task";
  const extra = clean.length > shown.length ? ` +${clean.length - shown.length}` : "";
  if (shown.length === 1) return `task: ${shown[0]}${extra}`;
  return `tasks: ${shown.join(", ")}${extra}`;
}

function who(user: string, workers: readonly string[]): string {
  const names = [...new Set(workers.map((w) => w.trim()).filter(Boolean))];
  if (user && names.length > 0) return `${user} · ${names.join(", ")} working`;
  if (names.length > 0) return `${names.join(", ")} working`;
  return user;
}

function gitPhrase(status: DirectoryStatus): { text: string; pullRequestUrl?: string } {
  if (!status.git) return { text: "not a git repository" };
  const parts: string[] = [];
  if (status.detached) parts.push(status.branch ? `detached ${status.branch}` : "detached");
  else parts.push(status.branch ? `branch ${status.branch}` : "branch unknown");
  if (status.changedFiles !== null) {
    const noun = status.changedFiles === 1 ? "file" : "files";
    const n = status.changedFilesCapped ? `${status.changedFiles}+` : String(status.changedFiles);
    parts.push(`${n} ${noun} changed`);
  }
  if (status.pullRequest) {
    parts.push(`PR #${status.pullRequest.number}`);
    return { text: parts.join(" · "), pullRequestUrl: status.pullRequest.url };
  }
  if (status.pullRequestChecked) parts.push("no open PR");
  else if (!status.detached) parts.push("PR not checked");
  return { text: parts.join(" · ") };
}

/** The status line under a project directory. The path itself is optional (the board heading has it). */
export function describeDirectory(input: {
  cwd: string;
  includePath?: boolean;
  /** Only the git facts (branch, changes, pull request): no task, no who is working. */
  compact?: boolean;
  status?: DirectoryStatus;
  phase: DirectoryPhase;
  tasks: readonly string[];
  workers: readonly string[];
}): { text: string; pullRequestUrl?: string } {
  const parts: string[] = [];
  if (input.includePath && input.cwd) parts.push(input.cwd);
  let pullRequestUrl: string | undefined;
  if (input.status) {
    const git = gitPhrase(input.status);
    parts.push(git.text);
    pullRequestUrl = git.pullRequestUrl;
  } else if (input.phase === "loading") parts.push("Checking git…");
  else if (input.phase === "failed") parts.push("Git status unavailable");
  if (input.compact) return { text: parts.join(" · "), pullRequestUrl };
  parts.push(taskPhrase(input.tasks));
  const person = who(input.status?.user ?? "", input.workers);
  if (person) parts.push(person);
  return { text: parts.join(" · "), pullRequestUrl };
}
