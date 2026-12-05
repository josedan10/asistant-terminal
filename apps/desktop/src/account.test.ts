import { describe, expect, it } from "vitest";
import { configFromEnv, parseDevices, parsePairing, parseStage, parseStep } from "./account.ts";

describe("account parsing", () => {
  it("accepts only the three stages", () => {
    expect(parseStage("signed_in")).toBe("signed_in");
    expect(() => parseStage("admin")).toThrow();
    expect(() => parseStage(1)).toThrow();
  });

  it("reads a step with or without an enrollment", () => {
    expect(parseStep({ stage: "needs_code", enrollment: null })).toEqual({
      stage: "needs_code",
      enrollment: undefined,
    });
    expect(
      parseStep({ stage: "needs_code", enrollment: { secret: "S", uri: "otpauth://x" } })
        .enrollment,
    ).toEqual({ secret: "S", uri: "otpauth://x" });
    expect(() => parseStep("nope")).toThrow();
  });

  it("keeps only well-formed devices and treats null as absent", () => {
    const list = parseDevices([
      { id: "a", name: "Mac", createdAt: "t", lastSeen: null, revokedAt: null },
      { id: 1, name: "bad" },
      "junk",
      { id: "b", name: "Old", revokedAt: "2026-01-01T00:00:00Z" },
    ]);
    expect(list.map((d) => d.id)).toEqual(["a", "b"]);
    expect(list[0]?.lastSeen).toBeUndefined();
    expect(list[1]?.revokedAt).toBe("2026-01-01T00:00:00Z");
    expect(parseDevices("nope")).toEqual([]);
  });

  it("needs both parts of a pairing", () => {
    expect(parsePairing({ code: "rkp_x", expiresAt: "t" })).toEqual({
      code: "rkp_x",
      expiresAt: "t",
    });
    expect(() => parsePairing({ code: "rkp_x" })).toThrow();
  });

  it("builds the sign-in settings only when both public values are present", () => {
    expect(
      configFromEnv({ VITE_SUPABASE_URL: " https://a.supabase.co ", VITE_SUPABASE_ANON_KEY: "k" }),
    ).toEqual({
      supabaseUrl: "https://a.supabase.co",
      anonKey: "k",
    });
    expect(configFromEnv({ VITE_SUPABASE_URL: "https://a.supabase.co" })).toBeNull();
    expect(configFromEnv({})).toBeNull();
    expect(configFromEnv({ VITE_SUPABASE_URL: "", VITE_SUPABASE_ANON_KEY: "k" })).toBeNull();
  });
});
