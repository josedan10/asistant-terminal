/**
 * Which lines a pull request actually changed: file -> new-side line numbers of added lines.
 * The AI review gate drops any finding outside this scope, so old code is never reviewed.
 */
export type Scope = Map<string, Set<number>>;

const HUNK = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

export function changedLines(diff: string): Scope {
  const scope: Scope = new Map();
  let file: string | null = null;
  let line = 0;
  // File headers ("--- a/x", "+++ b/x") only appear between "diff --git" and the first hunk.
  // Inside a hunk, "+++ …" is an added line whose content starts with "++".
  let inHunk = false;
  for (const raw of diff.split("\n")) {
    if (raw.startsWith("diff --git ")) {
      file = null;
      inHunk = false;
      continue;
    }
    if (!inHunk && raw.startsWith("+++ ")) {
      const path = raw.slice(4).trim();
      file = path === "/dev/null" ? null : path.replace(/^b\//, "");
      continue;
    }
    if (!inHunk && raw.startsWith("--- ")) continue;
    const hunk = HUNK.exec(raw);
    if (hunk) {
      line = Number(hunk[1]);
      inHunk = true;
      continue;
    }
    if (!file || raw.startsWith("\\")) continue;
    if (raw.startsWith("+")) {
      if (!scope.has(file)) scope.set(file, new Set());
      scope.get(file)?.add(line);
      line++;
    } else if (raw.startsWith(" ")) {
      line++;
    }
    // "-" lines exist only on the old side: no new-side line number.
  }
  return scope;
}

export function isInScope(scope: Scope, file: string, line: number): boolean {
  return scope.get(file)?.has(line) ?? false;
}
