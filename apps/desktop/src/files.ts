import { invoke } from "@tauri-apps/api/core";
import type { Action } from "./keys.ts";

export type EntryKind = "dir" | "file" | "link";

export interface FileEntry {
  name: string;
  kind: EntryKind;
}

/** One folder as `files.list` reports it. Names and kinds only, never contents. */
export interface Listing {
  path: string;
  parent: string | null;
  entries: FileEntry[];
  truncated: boolean;
}

export interface FilesApi {
  list(path: string): Promise<Listing>;
}

const KINDS: readonly string[] = ["dir", "file", "link"];

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** A name is one path segment: it never leaves the folder it is listed in. */
export function safeName(name: string): boolean {
  return name !== "" && name !== "." && name !== ".." && !/[/\\\0]/.test(name);
}

/** Drop malformed rows. A bad daemon reply becomes null, never a thrown parse. */
export function parseListing(raw: unknown): Listing | null {
  if (!isObj(raw) || typeof raw.path !== "string" || !Array.isArray(raw.entries)) return null;
  const entries = raw.entries.flatMap((e): FileEntry[] =>
    isObj(e) &&
    typeof e.name === "string" &&
    safeName(e.name) &&
    typeof e.kind === "string" &&
    KINDS.includes(e.kind)
      ? [{ name: e.name, kind: e.kind as EntryKind }]
      : [],
  );
  return {
    path: raw.path,
    parent: typeof raw.parent === "string" ? raw.parent : null,
    entries,
    truncated: raw.truncated === true,
  };
}

export const tauriFiles: FilesApi = {
  async list(path) {
    const listing = parseListing(await invoke("files_list", { path }));
    if (!listing) throw new Error("rookd sent a folder listing the app cannot read");
    return listing;
  },
};

/** The folder `name` inside `dir`. Null for a name that is not a single segment. */
export function childPath(dir: string, name: string): string | null {
  if (!safeName(name)) return null;
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return dir.endsWith(sep) ? `${dir}${name}` : `${dir}${sep}${name}`;
}

/** Where a Vim motion puts the cursor in a list of `length` rows. */
export function moveCursor(cursor: number, length: number, action: Action): number {
  if (length <= 0) return 0;
  const last = length - 1;
  const clamp = (n: number) => Math.min(last, Math.max(0, n));
  if (action.type === "move" || action.type === "page") return clamp(cursor + action.by);
  if (action.type === "goto") {
    if (action.where === "first") return 0;
    if (action.where === "last") return last;
    return clamp(action.where - 1);
  }
  return clamp(cursor);
}

export type ExplorerStep =
  | { type: "cursor"; cursor: number }
  | { type: "go"; path: string }
  | { type: "none" };

/**
 * What a motion does in a listing: j, k, gg, G and the paging keys move the cursor, l or Enter goes
 * into the folder (or the link, which rookd checks), h goes up while the parent is still in the project.
 */
export function step(listing: Listing, cursor: number, action: Action): ExplorerStep {
  if (action.type === "open") {
    const entry = listing.entries[cursor];
    if (!entry || entry.kind === "file") return { type: "none" };
    const path = childPath(listing.path, entry.name);
    return path ? { type: "go", path } : { type: "none" };
  }
  if (action.type === "close") {
    return listing.parent ? { type: "go", path: listing.parent } : { type: "none" };
  }
  if (action.type === "move" || action.type === "page" || action.type === "goto") {
    return { type: "cursor", cursor: moveCursor(cursor, listing.entries.length, action) };
  }
  return { type: "none" };
}
