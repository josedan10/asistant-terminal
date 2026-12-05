import { beforeEach, describe, expect, it } from "vitest";
import { Auth, challengeFor } from "../site/auth.js";

type Init = { method: string; headers: Record<string, string>; body?: string } & RequestInit;
type Call = {
  method: string;
  path: string;
  headers: Record<string, string>;
  body: Record<string, unknown> | undefined;
  init: Init;
};

function setup(route: (c: Call) => { status?: number; json?: unknown } | "network") {
  const calls: Call[] = [];
  const fetchImpl = (async (input: string, init: Init) => {
    const path = new URL(input).pathname.replace("/auth/v1", "") + new URL(input).search;
    const call: Call = {
      method: init.method,
      path,
      headers: init.headers,
      body: init.body ? JSON.parse(init.body) : undefined,
      init,
    };
    calls.push(call);
    const r = route(call);
    if (r === "network") throw new TypeError("failed");
    const status = r.status ?? 200;
    return { ok: status < 300, status, json: async () => r.json ?? {} };
  }) as unknown as typeof fetch;
  const auth = new Auth({
    supabaseUrl: "https://abc.supabase.co/",
    anonKey: "anon-public",
    fetchImpl,
    crypto: globalThis.crypto,
    storage: window.sessionStorage,
  });
  return { auth, calls };
}

const session = { access_token: "at", refresh_token: "rt", expires_at: 1900000000 };

describe("PKCE", () => {
  beforeEach(() => window.sessionStorage.clear());

  it("matches the RFC 7636 example", async () => {
    expect(await challengeFor("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", crypto.subtle)).toBe(
      "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
    );
  });

  it("sends the browser to GitHub with the challenge, and keeps only the verifier", async () => {
    const { auth } = setup(() => ({}));
    const u = new URL(await auth.githubUrl("https://relay.example/"));
    expect(u.origin + u.pathname).toBe("https://abc.supabase.co/auth/v1/authorize");
    expect(u.searchParams.get("provider")).toBe("github");
    expect(u.searchParams.get("redirect_to")).toBe("https://relay.example/");
    expect(u.searchParams.get("code_challenge_method")).toBe("s256");
    const verifier = window.sessionStorage.getItem("rook.pkce") as string;
    expect(verifier.length).toBeGreaterThanOrEqual(43);
    expect(u.searchParams.get("code_challenge")).toBe(await challengeFor(verifier, crypto.subtle));
    expect(window.sessionStorage.length).toBe(1);
  });

  it("uses the verifier once", async () => {
    const { auth, calls } = setup(() => ({ json: session }));
    await auth.githubUrl("https://relay.example/");
    const verifier = window.sessionStorage.getItem("rook.pkce");
    const s = await auth.finish("the-code");
    expect(s).toEqual({ accessToken: "at", refreshToken: "rt", expiresAt: 1900000000 });
    expect(calls[0]?.path).toBe("/token?grant_type=pkce");
    expect(calls[0]?.body).toEqual({ auth_code: "the-code", code_verifier: verifier });
    expect(window.sessionStorage.length).toBe(0);
    await expect(auth.finish("again")).rejects.toThrow(/not started here/);
    expect(calls).toHaveLength(1);
  });
});

describe("calls", () => {
  beforeEach(() => window.sessionStorage.clear());

  it("send the anon key, never cookies or a referrer, and follow no redirects", async () => {
    const { auth, calls } = setup(() => ({ json: session }));
    await auth.refresh("old");
    const c = calls[0] as Call;
    expect(c.headers.apikey).toBe("anon-public");
    expect(c.body).toEqual({ refresh_token: "old" });
    expect(c.init.credentials).toBe("omit");
    expect(c.init.redirect).toBe("error");
    expect(c.init.referrerPolicy).toBe("no-referrer");
  });

  it("report the server's reason as one clean line, without tokens", async () => {
    const { auth } = setup(() => ({
      status: 400,
      json: { msg: `Invalid code\u001b[2J${"x".repeat(400)}`, access_token: "leak" },
    }));
    const e = (await auth.refresh("r").catch((x: Error) => x)) as Error;
    expect(e.message).toContain("Invalid code");
    expect(e.message.length).toBeLessThanOrEqual(160);
    expect(e.message).not.toContain("leak");
    // biome-ignore lint/suspicious/noControlCharactersInRegex: asserting none are left
    expect(e.message).not.toMatch(/[\u0000-\u001f]/);
  });

  it("turn a network failure into a plain message", async () => {
    const { auth } = setup(() => "network");
    await expect(auth.refresh("r")).rejects.toThrow("could not reach the sign-in server");
  });

  it("refuse a reply that is not a session", async () => {
    const { auth } = setup(() => ({ json: { access_token: "only" } }));
    await expect(auth.refresh("r")).rejects.toThrow(/unexpected/);
  });
});

describe("the authenticator step", () => {
  it("finds a verified factor, ignoring unverified ones", async () => {
    const { auth } = setup(() => ({
      json: {
        factors: [
          { id: "a", factor_type: "totp", status: "unverified" },
          { id: "b", factor_type: "totp", status: "verified" },
        ],
      },
    }));
    expect(await auth.verifiedTotp("at")).toBe("b");
    const none = setup(() => ({ json: {} }));
    expect(await none.auth.verifiedTotp("at")).toBeNull();
  });

  it("enrolls, then verifies through a challenge to reach aal2", async () => {
    const { auth, calls } = setup((c) => {
      if (c.path === "/factors")
        return { json: { id: "f-1", totp: { uri: "otpauth://x", secret: "JBSWY3DP" } } };
      if (c.path.endsWith("/challenge")) return { json: { id: "ch-1" } };
      return { json: { access_token: "aal2", refresh_token: "rt2", expires_at: 1 } };
    });
    const e = await auth.enroll("at");
    expect(e).toEqual({ factorId: "f-1", uri: "otpauth://x", secret: "JBSWY3DP" });
    const s = await auth.verify("at", e.factorId, " 123456 ");
    expect(s.accessToken).toBe("aal2");
    expect(calls.map((c) => c.path)).toEqual([
      "/factors",
      "/factors/f-1/challenge",
      "/factors/f-1/verify",
    ]);
    expect(calls[2]?.body).toEqual({ challenge_id: "ch-1", code: "123456" });
    expect(calls[1]?.headers.authorization).toBe("Bearer at");
  });

  it("never sends a malformed code or factor id", async () => {
    const { auth, calls } = setup(() => ({}));
    for (const code of ["12345", "1234567", "12345a", ""]) {
      await expect(auth.verify("at", "f-1", code)).rejects.toThrow(/six digits/);
    }
    await expect(auth.verify("at", "../x", "123456")).rejects.toThrow();
    expect(calls).toHaveLength(0);
  });
});
