import { describe, expect, it } from "vitest";
import {
  type DirectoryStatus,
  describeDirectory,
  parseDirectoryStatus,
} from "./directoryStatus.ts";

const status = (extra: Partial<DirectoryStatus> = {}): DirectoryStatus => ({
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
});

describe("parseDirectoryStatus", () => {
  it("keeps a well-formed row and drops a broken one", () => {
    const parsed = parseDirectoryStatus({
      directories: [
        {
          path: "/repo",
          git: true,
          branch: "main",
          detached: false,
          changedFiles: 2.8,
          changedFilesCapped: false,
          pullRequest: { number: 12, url: "https://github.com/a/b/pull/12", title: "Fix it" },
          pullRequestChecked: true,
          user: "jd",
        },
        { path: "/nope" },
      ],
    });
    expect(parsed).toEqual([
      status({
        changedFiles: 2,
        pullRequest: { number: 12, url: "https://github.com/a/b/pull/12", title: "Fix it" },
      }),
    ]);
  });
});

describe("describeDirectory", () => {
  it("names the branch, the changes, the pull request, the task and who is working", () => {
    const facts = describeDirectory({
      cwd: "/repo",
      status: status({
        pullRequest: { number: 12, url: "https://github.com/a/b/pull/12", title: "Fix it" },
      }),
      phase: "ready",
      tasks: ["fix the board"],
      workers: ["claude"],
    });
    expect(facts.text).toBe(
      "branch main · 2 files changed · PR #12 · task: fix the board · jd · claude working",
    );
    expect(facts.pullRequestUrl).toBe("https://github.com/a/b/pull/12");
  });

  it("says when git, the pull request and the task are absent", () => {
    expect(
      describeDirectory({
        cwd: "/plain",
        includePath: true,
        status: status({
          path: "/plain",
          git: false,
          branch: null,
          changedFiles: null,
          pullRequestChecked: false,
          user: "jd",
        }),
        phase: "ready",
        tasks: [],
        workers: [],
      }).text,
    ).toBe("/plain · not a git repository · no related task · jd");
  });

  it("does not call a missing lookup 'no open PR'", () => {
    expect(
      describeDirectory({
        cwd: "/repo",
        status: status({ pullRequestChecked: false, changedFiles: 1 }),
        phase: "ready",
        tasks: [],
        workers: [],
      }).text,
    ).toBe("branch main · 1 file changed · PR not checked · no related task · jd");
  });

  it("compact keeps only the git facts", () => {
    const facts = describeDirectory({
      cwd: "/repo",
      compact: true,
      status: status({}),
      phase: "ready",
      tasks: ["fix the board"],
      workers: ["claude"],
    });
    expect(facts.text).toBe("branch main · 2 files changed · no open PR");
  });
});
