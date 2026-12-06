import { describe, expect, it } from "vitest";
import { describeBase, parseChanges, parsePatch } from "./changes.ts";

const PATCH = `diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,3 @@
 fn main() {
-    old();
+    new();
 }
diff --git a/old.txt b/renamed.txt
similarity index 90%
rename from old.txt
rename to renamed.txt
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/logo.png b/logo.png
new file mode 100644
Binary files /dev/null and b/logo.png differ
diff --git a/n.txt b/n.txt
new file mode 100644
--- /dev/null
+++ b/n.txt
@@ -0,0 +1,2 @@
+one
+two
\\ No newline at end of file
`;

describe("parsePatch", () => {
  const files = parsePatch(PATCH);

  it("splits the patch into files with their kind of change", () => {
    expect(files.map((f) => [f.path, f.status, f.binary])).toEqual([
      ["src/a.rs", "modified", false],
      ["renamed.txt", "renamed", false],
      ["gone.txt", "deleted", false],
      ["logo.png", "added", true],
      ["n.txt", "added", false],
    ]);
    expect(files[1]?.from).toBe("old.txt");
  });

  it("numbers lines on both sides and counts additions and deletions", () => {
    const a = files[0];
    expect(a?.additions).toBe(1);
    expect(a?.deletions).toBe(1);
    expect(a?.hunks[0]?.lines).toEqual([
      { kind: "ctx", text: "fn main() {", old: 1, new: 1 },
      { kind: "del", text: "    old();", old: 2 },
      { kind: "add", text: "    new();", new: 2 },
      { kind: "ctx", text: "}", old: 3, new: 3 },
    ]);
    const n = files[4];
    expect(n?.hunks[0]?.lines.map((l) => [l.kind, l.new])).toEqual([
      ["add", 1],
      ["add", 2],
      ["note", undefined],
    ]);
  });

  it("does not mistake hunk lines that look like headers", () => {
    const tricky = `diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,2 +1,2 @@
---- a dash line
++++ a plus line
`;
    const [f] = parsePatch(tricky);
    expect(f?.hunks[0]?.lines.map((l) => [l.kind, l.text])).toEqual([
      ["del", "--- a dash line"],
      ["add", "+++ a plus line"],
    ]);
  });

  it("is empty for an empty patch", () => {
    expect(parsePatch("")).toEqual([]);
  });
});

describe("parseChanges", () => {
  it("keeps well-formed fields and drops the rest", () => {
    expect(
      parseChanges({
        git: true,
        against: "start",
        base: "abc123def456",
        patch: "p",
        truncated: true,
        untrackedSkipped: 2,
      }),
    ).toEqual({
      git: true,
      against: "start",
      base: "abc123def456",
      patch: "p",
      truncated: true,
      untrackedSkipped: 2,
    });
    expect(parseChanges({ git: "yes", against: "rm -rf", patch: 5, untrackedSkipped: -1 })).toEqual(
      {
        git: false,
        against: "head",
        base: null,
        patch: "",
        truncated: false,
        untrackedSkipped: 0,
      },
    );
    expect(parseChanges(null).git).toBe(false);
  });

  it("says what the diff is compared with", () => {
    const c = parseChanges({ git: true, against: "start", base: "abc" });
    expect(describeBase(c)).toContain("worktree started (abc)");
    expect(describeBase({ ...c, against: "head" })).toContain("Uncommitted changes against abc");
    expect(describeBase({ ...c, against: "empty" })).toContain("no commit yet");
  });
});
