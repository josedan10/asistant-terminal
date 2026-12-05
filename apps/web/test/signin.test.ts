import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { start } from "../site/app.js";
import { Auth } from "../site/auth.js";
import { FakeSocket, WS } from "./fake.js";

const flush = () => new Promise((r) => setTimeout(r, 0));
const buttons = () => [...document.querySelectorAll("button")] as HTMLButtonElement[];
const byText = (t: string) =>
  buttons().find((b) => b.textContent?.includes(t)) as HTMLButtonElement;
const status = () => document.getElementById("status")?.textContent ?? "";

type Body = Record<string, unknown>;
type Route = (method: string, path: string, body: Body) => { status?: number; json: unknown };

function boot(route: Route, search = "") {
  document.body.innerHTML = '<header><p id="status"></p></header><main id="app"></main>';
  const calls: string[] = [];
  const fetchImpl = (async (input: string, init: { method: string; body?: string }) => {
    const u = new URL(input);
    const path = u.pathname.replace("/auth/v1", "") + u.search;
    calls.push(`${init.method} ${path}`);
    const r = route(init.method, path, init.body ? JSON.parse(init.body) : {});
    const st = r.status ?? 200;
    return { ok: st < 300, status: st, json: async () => r.json };
  }) as unknown as typeof fetch;
  const auth = new Auth({
    supabaseUrl: "https://abc.supabase.co",
    anonKey: "anon",
    fetchImpl,
    crypto: globalThis.crypto,
    storage: window.sessionStorage,
  });
  const nav = { assigned: [] as string[], replaced: [] as string[] };
  start({
    doc: document,
    url: "wss://relay.example/ws",
    WebSocketImpl: WS,
    now: () => 0,
    auth,
    page: {
      origin: "https://relay.example",
      pathname: "/",
      search,
      assign: (u) => nav.assigned.push(u),
      replace: (u) => nav.replaced.push(u),
    },
  });
  return { calls, nav };
}

const aal1 = { access_token: "aal1-token", refresh_token: "rt1", expires_at: 1 };
const aal2 = { access_token: "aal2-token", refresh_token: "rt2", expires_at: 1 };
const enrolled: Route = (_m, p, body) => {
  if (p.startsWith("/token?grant_type=pkce")) return { json: aal1 };
  if (p.startsWith("/token?grant_type=refresh_token"))
    return { json: { ...aal2, access_token: "aal2-fresh" } };
  if (p === "/user")
    return { json: { factors: [{ id: "f1", factor_type: "totp", status: "verified" }] } };
  if (p === "/factors/f1/challenge") return { json: { id: "c1" } };
  if (p === "/factors/f1/verify") {
    return body.code === "123456"
      ? { json: aal2 }
      : { status: 400, json: { msg: "Invalid TOTP code" } };
  }
  return { status: 404, json: {} };
};

async function typeCode(code: string) {
  (document.querySelector("input") as HTMLInputElement).value = code;
  (document.querySelector("form") as HTMLFormElement).dispatchEvent(
    new Event("submit", { cancelable: true }),
  );
  await flush();
}

describe("signing in with GitHub", () => {
  beforeEach(() => window.sessionStorage.clear());
  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("offers GitHub first and keeps the token form behind a disclosure", async () => {
    const { nav } = boot(enrolled);
    expect(document.querySelector("details form")).not.toBeNull();
    byText("Sign in with GitHub").click();
    // The challenge is hashed with WebCrypto, which can take longer than a tick.
    await vi.waitFor(() => expect(nav.assigned).toHaveLength(1));
    const url = new URL(nav.assigned[0] as string);
    expect(url.origin + url.pathname).toBe("https://abc.supabase.co/auth/v1/authorize");
    expect(url.searchParams.get("redirect_to")).toBe("https://relay.example/");
  });

  it("comes back with a code, asks for the authenticator code, then connects with the aal2 token", async () => {
    window.sessionStorage.setItem("rook.pkce", "v".repeat(43));
    const { nav, calls } = boot(enrolled, "?code=abc");
    expect(nav.replaced).toEqual(["/"]); // the code leaves the address bar at once
    await flush();
    expect(calls).toContain("POST /token?grant_type=pkce");
    expect(status()).toContain("authenticator");
    expect(document.querySelector("input")?.autocomplete).toBe("one-time-code");
    expect(FakeSocket.last?.sent ?? []).toHaveLength(0); // aal1 is never sent to the relay

    await typeCode("123456");
    const ws = FakeSocket.last;
    ws.serverOpen();
    expect(ws.sent[0]).toMatchObject({ type: "hello", role: "viewer", token: "aal2-token" });
    expect(JSON.stringify(ws.sent)).not.toContain("aal1-token");
    expect((document.querySelector("input") as HTMLInputElement | null)?.value ?? "").toBe("");
  });

  it("stays on the code form after a wrong code and says why", async () => {
    window.sessionStorage.setItem("rook.pkce", "v".repeat(43));
    boot(enrolled, "?code=abc");
    await flush();
    await typeCode("000000");
    expect(status()).toContain("Invalid TOTP code");
    expect(document.querySelector("input")).not.toBeNull();
  });

  it("enrolls on a first sign-in and shows the secret as text", async () => {
    window.sessionStorage.setItem("rook.pkce", "v".repeat(43));
    boot((m, p, b) => {
      if (p === "/user") return { json: { factors: [] } };
      if (p === "/factors")
        return {
          json: { id: "f9", totp: { uri: "otpauth://totp/Rook?secret=S", secret: "JBSWY3DP" } },
        };
      if (p === "/factors/f9/challenge") return { json: { id: "c" } };
      if (p === "/factors/f9/verify") return { json: aal2 };
      return enrolled(m, p, b);
    }, "?code=abc");
    await flush();
    expect(document.body.textContent).toContain("Secret: JBSWY3DP");
    expect(document.querySelector("img, canvas, svg")).toBeNull();
    await typeCode("123456");
    expect(FakeSocket.last).toBeDefined();
  });

  it("a failed exchange returns to sign-in with a message", async () => {
    boot(() => ({ status: 400, json: { error_description: "bad code" } }), "?code=abc");
    await flush();
    expect(status()).toContain("Sign-in failed: this sign-in was not started here");
    expect(buttons().some((b) => b.textContent?.includes("Sign in with GitHub"))).toBe(true);
  });

  it("reports a refusal from GitHub without trusting it as markup", async () => {
    boot(enrolled, "?error=access_denied&error_description=%3Cb%3Eno%3C%2Fb%3E");
    expect(status()).toContain("<b>no</b>");
    expect(document.querySelector("#status b")).toBeNull();
  });

  it("reconnects with a refreshed session after the connection drops", async () => {
    window.sessionStorage.setItem("rook.pkce", "v".repeat(43));
    boot(enrolled, "?code=abc");
    await flush();
    await typeCode("123456");
    FakeSocket.last.serverOpen();
    FakeSocket.last.serverClose(1006);
    byText("Reconnect").click();
    await flush();
    FakeSocket.last.serverOpen();
    expect(FakeSocket.last.sent[0]).toMatchObject({ token: "aal2-fresh" });
  });

  it("without sign-in configured the page is just the token form", () => {
    document.body.innerHTML = '<header><p id="status"></p></header><main id="app"></main>';
    start({ doc: document, url: "wss://relay.example/ws", WebSocketImpl: WS });
    expect(buttons().some((b) => b.textContent?.includes("GitHub"))).toBe(false);
    expect(document.querySelector("form")).not.toBeNull();
  });
});
