/**
 * Whether the commits Claude Code makes for a session get its `Co-Authored-By` trailer. On by
 * default, as Claude Code does it; off leaves the trailer out of every launch from the desktop.
 */
export const COAUTHOR_DEFAULT = true;

const KEY = "rook.coauthorCommits";

export function loadCoauthor(storage: Pick<Storage, "getItem"> = localStorage): boolean {
  try {
    const raw = storage.getItem(KEY);
    if (raw === "true") return true;
    if (raw === "false") return false;
    return COAUTHOR_DEFAULT;
  } catch {
    return COAUTHOR_DEFAULT;
  }
}

export function saveCoauthor(on: boolean, storage: Pick<Storage, "setItem"> = localStorage): void {
  storage.setItem(KEY, on ? "true" : "false");
}
