import { describe, expect, it } from "vitest";
import { parseAudit, parseStatus } from "./sync.ts";

describe("parseStatus", () => {
  it("reads the daemon's status", () => {
    expect(
      parseStatus({
        enabled: true,
        relayUrl: "wss://r.example/ws",
        state: "online",
        since: 5,
        extra: "ignored",
      }),
    ).toEqual({
      enabled: true,
      relayUrl: "wss://r.example/ws",
      state: "online",
      lastError: undefined,
      since: 5,
    });
  });

  it("refuses a status it does not understand", () => {
    expect(() => parseStatus(null)).toThrow();
    expect(() => parseStatus({ state: "weird" })).toThrow();
    expect(() => parseStatus({ enabled: true })).toThrow();
  });
});

describe("parseAudit", () => {
  const row = { id: 3, ts: 9, userId: "u", commandId: "c", kind: "stop", ok: true };

  it("keeps well-formed rows and the next-page marker", () => {
    const page = parseAudit({
      entries: [row, { ...row, id: 2, target: "s1", reason: "x" }],
      nextBefore: 2,
    });
    expect(page.entries.map((e) => e.id)).toEqual([3, 2]);
    expect(page.entries[1]).toMatchObject({ target: "s1", reason: "x" });
    expect(page.nextBefore).toBe(2);
  });

  it("drops malformed rows and tolerates garbage", () => {
    expect(parseAudit({ entries: [row, { id: "x" }, null, 7] }).entries).toHaveLength(1);
    expect(parseAudit(undefined)).toEqual({ entries: [] });
    expect(parseAudit({ entries: "no" })).toEqual({ entries: [] });
  });
});
