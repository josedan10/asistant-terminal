import { describe, expect, it } from "vitest";
import { leaks, sanitizeCapture, sanitizeText } from "../src/sanitize.ts";

// Build secret-shaped values at runtime so no secret-like literal lives in the repo.
const key = (prefix: string, n: number) => prefix + "a1B2c3D4".repeat(8).slice(0, n);
const ctx = { user: "alice" };

describe("sanitizeText", () => {
  it("replaces home paths and the username", () => {
    expect(sanitizeText("/Users/alice/Code/x and /home/alice/y, by alice", ctx)).toBe(
      "<HOME>/Code/x and <HOME>/y, by <USER>",
    );
  });

  it("replaces emails", () => {
    expect(sanitizeText("mail dev.person+x@example.co.uk now", ctx)).toBe("mail <EMAIL> now");
  });

  it.each([
    ["OpenAI/Anthropic-style", key("sk-ant-", 40)],
    ["GitHub token", key("ghp_", 36)],
    ["GitHub fine-grained", key("github_pat_", 60)],
    ["AWS key id", "AKIA" + "ABCDEFGHIJKLMNOP"],
    ["Slack token", key("xoxb-", 30)],
    ["Bearer header", `Bearer ${key("", 32)}`],
    ["long hex secret", "f".repeat(16) + "0123456789abcdef".repeat(2)],
  ])("redacts %s", (_name, secret) => {
    const out = sanitizeText(`token=${secret} end`, ctx);
    expect(out).toContain("<REDACTED>");
    expect(out).not.toContain(secret);
  });

  it("leaves ordinary text alone", () => {
    expect(sanitizeText("Read README.md, 12 tokens, id t1", ctx)).toBe(
      "Read README.md, 12 tokens, id t1",
    );
  });
});

describe("sanitizeCapture", () => {
  const header = {
    agent: "claude",
    version: "2.1.332",
    capturedAt: "2026-11-28",
    command: "claude -p",
  };

  it("sanitizes every string in every JSON line, keeps JSON valid, prepends a header", () => {
    const raw = [
      JSON.stringify({ type: "init", cwd: "/Users/alice/repo", nested: { email: "a@b.io" } }),
      "",
      JSON.stringify({
        type: "tool",
        input: { cmd: `curl -H 'Authorization: Bearer ${key("", 40)}'` },
      }),
    ].join("\n");
    const lines = sanitizeCapture(raw, header, ctx).trim().split("\n");
    expect(lines).toHaveLength(3); // header + 2 events (blank dropped)
    const parsed = lines.map((l) => JSON.parse(l));
    expect(parsed[0]).toEqual({ _fixture: header });
    expect(parsed[1].cwd).toBe("<HOME>/repo");
    expect(parsed[1].nested.email).toBe("<EMAIL>");
    expect(parsed[2].input.cmd).toContain("<REDACTED>");
  });

  it("sanitizes object keys too", () => {
    const raw = JSON.stringify({ "/Users/alice/file.ts": 1 });
    expect(sanitizeCapture(raw, header, ctx)).toContain("<HOME>/file.ts");
  });

  it("rejects non-JSON lines instead of passing them through", () => {
    expect(() => sanitizeCapture("not json", header, ctx)).toThrow(/line 1/);
  });
});

describe("leaks", () => {
  it("finds what the sanitizer would have removed", () => {
    expect(leaks("x /Users/bob/y a@b.io", { user: "bob" }).length).toBeGreaterThanOrEqual(2);
    expect(leaks("<HOME>/y <EMAIL>", { user: "bob" })).toEqual([]);
  });
});

describe("sanitize: workspace paths and personal setup", () => {
  const header = { agent: "claude", version: "1", capturedAt: "2026-11-28", command: "x" };

  it("replaces the capture workspace with <WORKSPACE>", () => {
    const c = { user: "alice", workspace: "/private/tmp/run-42/sample-repo" };
    expect(sanitizeText("cwd=/private/tmp/run-42/sample-repo/src/math.ts", c)).toBe(
      "cwd=<WORKSPACE>/src/math.ts",
    );
  });

  it("replaces the workspace path when a tool encodes it with dashes", () => {
    const c = { user: "alice", workspace: "/private/tmp/run-42/my.repo" };
    expect(sanitizeText("~/.claude/projects/-private-tmp-run-42-my-repo/s.jsonl", c)).toBe(
      "~/.claude/projects/<WORKSPACE>/s.jsonl",
    );
  });

  it("replaces home dirs encoded into path segments (e.g. -Users-alice-Code-x)", () => {
    expect(sanitizeText("/tmp/claude-501/-Users-alice-Code-Personal-app/x", ctx)).toBe(
      "/tmp/claude-501/-<HOME>-Code-Personal-app/x",
    );
  });

  it("redacts personal setup lists to a count", () => {
    const raw = JSON.stringify({
      type: "system",
      skills: ["a", "b", "c"],
      plugins: [{ name: "p" }],
      tools: ["Read"],
    });
    const e = JSON.parse(sanitizeCapture(raw, header, ctx).trim().split("\n")[1] as string);
    expect(e.skills).toEqual(["<redacted: 3 items>"]);
    expect(e.plugins).toEqual(["<redacted: 1 items>"]);
    expect(e.tools).toEqual(["Read"]); // protocol-relevant lists are kept
  });

  it("redacts headless available_commands.commands (Grok)", () => {
    const raw = JSON.stringify({
      type: "available_commands",
      tools: ["read_file"],
      commands: [{ name: "my-private-skill" }],
    });
    const e = JSON.parse(sanitizeCapture(raw, header, ctx).trim().split("\n")[1] as string);
    expect(e.commands).toEqual(["<redacted: 1 items>"]);
    expect(e.tools).toEqual(["read_file"]);
  });

  it("redacts ACP availableCommands (skills and plugin commands)", () => {
    const raw = JSON.stringify({
      update: {
        sessionUpdate: "available_commands_update",
        availableCommands: [{ name: "my-private-skill" }],
      },
    });
    const line = sanitizeCapture(raw, header, ctx).trim().split("\n")[1] as string;
    expect(line).not.toContain("my-private-skill");
    expect(JSON.parse(line).update.availableCommands).toEqual(["<redacted: 1 items>"]);
  });
});
