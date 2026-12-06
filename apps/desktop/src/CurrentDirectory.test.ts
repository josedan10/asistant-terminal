import { describe, expect, it } from "vitest";
import { branchLabel, changesLabel } from "./CurrentDirectory.tsx";
import type { DirectoryStatus } from "./directoryStatus.ts";

function status(extra: Partial<DirectoryStatus> = {}): DirectoryStatus {
  return {
    path: "/repo",
    git: true,
    branch: "main",
    detached: false,
    changedFiles: 2,
    changedFilesCapped: false,
    pullRequest: null,
    pullRequestChecked: true,
    user: "jd",
    ...extra,
  };
}

describe("branchLabel", () => {
  it("names the branch without hiding the directory while git is still answering", () => {
    expect(branchLabel("", undefined, "idle")).toBe("—");
    expect(branchLabel("/repo", undefined, "loading")).toBe("Checking…");
    expect(branchLabel("/repo", undefined, "failed")).toBe("Unavailable");
    expect(
      branchLabel("/repo", status({ git: false, branch: null, changedFiles: null }), "ready"),
    ).toBe("Not a git repository");
    expect(branchLabel("/repo", status({ detached: true, branch: "abc123" }), "ready")).toBe(
      "detached abc123",
    );
    expect(branchLabel("/repo", status(), "ready")).toBe("main");
  });
});

describe("changesLabel", () => {
  it("counts changed files", () => {
    expect(changesLabel(undefined)).toBe("—");
    expect(changesLabel(status({ changedFiles: 1 }))).toBe("1 file");
    expect(changesLabel(status({ changedFiles: 4, changedFilesCapped: true }))).toBe("4+ files");
  });
});
