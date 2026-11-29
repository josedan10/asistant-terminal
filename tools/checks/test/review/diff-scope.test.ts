import { describe, expect, it } from "vitest";
import { changedLines, isInScope } from "../../src/review/diff-scope.ts";

const DIFF = `diff --git a/src/math.ts b/src/math.ts
index 1111111..2222222 100644
--- a/src/math.ts
+++ b/src/math.ts
@@ -1,3 +1,4 @@
 export function add(a: number, b: number): number {
-  return a + b;
+  // fast path
+  return a + b;
 }
@@ -10,2 +11,3 @@ export function sub() {
   x();
+  y();
   z();
diff --git a/src/new.ts b/src/new.ts
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/src/new.ts
@@ -0,0 +1,2 @@
+export const a = 1;
+export const b = 2;
\\ No newline at end of file
diff --git a/old.ts b/old.ts
deleted file mode 100644
--- a/old.ts
+++ /dev/null
@@ -1,1 +0,0 @@
-gone();
diff --git a/a/before.ts b/a/after.ts
similarity index 90%
rename from a/before.ts
rename to a/after.ts
--- a/a/before.ts
+++ b/a/after.ts
@@ -5,1 +5,1 @@
-old();
+renamed();
`;

describe("changedLines", () => {
  const scope = changedLines(DIFF);

  it("maps added lines to new-file line numbers across hunks", () => {
    expect([...(scope.get("src/math.ts") ?? [])].sort((a, b) => a - b)).toEqual([2, 3, 12]);
  });

  it("covers new files and ignores the no-newline marker", () => {
    expect([...(scope.get("src/new.ts") ?? [])]).toEqual([1, 2]);
  });

  it("has no scope for deleted files", () => {
    expect(scope.has("old.ts")).toBe(false);
  });

  it("uses the new path for renames", () => {
    expect([...(scope.get("a/after.ts") ?? [])]).toEqual([5]);
    expect(scope.has("a/before.ts")).toBe(false);
  });

  it("isInScope only accepts changed lines", () => {
    expect(isInScope(scope, "src/math.ts", 3)).toBe(true);
    expect(isInScope(scope, "src/math.ts", 1)).toBe(false); // context line, old code
    expect(isInScope(scope, "src/other.ts", 1)).toBe(false);
  });

  it("returns an empty scope for an empty diff", () => {
    expect(changedLines("").size).toBe(0);
  });
});

describe("changedLines: content that looks like diff headers", () => {
  it("treats an added line starting with '++ ' (shown as '+++ ') as an added line, not a header", () => {
    const diff = [
      "diff --git a/notes.md b/notes.md",
      "--- a/notes.md",
      "+++ b/notes.md",
      "@@ -1,1 +1,3 @@",
      " title",
      "+++ added line that starts with ++",
      "+--- added line that starts with --",
    ].join("\n");
    const scope = changedLines(diff);
    expect([...(scope.get("notes.md") ?? [])]).toEqual([2, 3]);
    expect(scope.size).toBe(1);
  });
});
