import type { ServerMsg } from "@rook/protocol";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { closeReason, Viewer } from "../site/client.js";
import { FakeSocket, WS } from "./fake.js";

const TOKEN = "eyJ.secret.token";

function make() {
  const seen: ServerMsg[] = [];
  const closed: string[] = [];
  const v = new Viewer({
    url: "wss://relay.example/ws",
    token: TOKEN,
    WebSocketImpl: WS,
    onMessage: (m) => seen.push(m),
    onClose: (r) => closed.push(r),
  });
  return { v, seen, closed, ws: FakeSocket.last };
}

describe("Viewer", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("signs in with the token in the first frame, never in the URL", () => {
    const { ws } = make();
    expect(ws.url).not.toContain("secret");
    ws.serverOpen();
    expect(ws.sent[0]).toEqual({ type: "hello", v: 1, role: "viewer", token: TOKEN });
  });

  it("pings so the relay's idle timeout never fires", () => {
    const { ws } = make();
    ws.serverOpen();
    vi.advanceTimersByTime(41_000);
    expect(ws.sent.filter((m) => m.type === "ping")).toHaveLength(2);
  });

  it("passes messages on and ignores junk and binary frames", () => {
    const { ws, seen } = make();
    ws.serverOpen();
    ws.serverSend({ type: "ready", userId: "u" });
    ws.serverSend("not json");
    ws.serverSend("[]");
    ws.serverSend({ nope: 1 });
    ws.dispatchEvent(new MessageEvent("message", { data: new ArrayBuffer(4) }));
    expect(seen).toEqual([{ type: "ready", userId: "u" }]);
  });

  it("resolves a command when the computer did it and rejects with why when it did not", async () => {
    const { v, ws } = make();
    ws.serverOpen();
    const ok = v.command("m", { kind: "stop", sessionId: "s1" });
    const sent = ws.sent.find((m) => m.type === "command") as {
      id: string;
      computerId: string;
      command: unknown;
    };
    expect(sent.computerId).toBe("m");
    expect(sent.command).toEqual({ kind: "stop", sessionId: "s1" });
    ws.serverSend({ type: "command_result", id: sent.id, computerId: "m", ok: true });
    await expect(ok).resolves.toBeUndefined();

    const no = v.command("m", { kind: "approve", approvalId: "a" });
    const second = ws.sent.filter((m) => m.type === "command")[1] as { id: string };
    ws.serverSend({
      type: "command_result",
      id: second.id,
      computerId: "m",
      ok: false,
      reason: "deny-only",
    });
    await expect(no).rejects.toThrow("deny-only");
  });

  it("gives up on a command nobody answers", async () => {
    const { v, ws } = make();
    ws.serverOpen();
    const p = v.command("m", { kind: "stop_all" });
    const assertion = expect(p).rejects.toThrow("did not answer in time");
    await vi.advanceTimersByTimeAsync(31_000);
    await assertion;
  });

  it("fails commands in flight when the connection closes, and says why", async () => {
    const { v, ws, closed } = make();
    ws.serverOpen();
    const p = v.command("m", { kind: "stop_all" });
    const assertion = expect(p).rejects.toThrow("connection closed");
    ws.serverClose(4401);
    await assertion;
    expect(closed).toEqual(["not signed in: the token is wrong or expired"]);
    vi.advanceTimersByTime(60_000);
    expect(ws.sent.filter((m) => m.type === "ping")).toHaveLength(0);
  });

  it("words the relay's close codes", () => {
    expect(closeReason(4403)).toContain("two-factor");
    expect(closeReason(4429)).toContain("too many");
    expect(closeReason(1006)).toBe("disconnected (code 1006)");
  });
});
