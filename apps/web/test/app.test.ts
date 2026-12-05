import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { start } from "../site/app.js";
import { FakeSocket, WS } from "./fake.js";

const card = (id: string, task: string) => ({
  id,
  rootId: id,
  agent: "claude",
  state: "needs_approval",
  task,
  createdAt: 1,
  updatedAt: 1,
  tokens: {},
  costUsd: 0.25,
  costEstimatedUsd: 0,
  pendingApprovals: 1,
});
const approval = (id: string, canAllow = true) => ({
  id,
  sessionId: "s1",
  agent: "claude",
  tool: "Bash",
  action: "cargo test",
  risk: "low",
  canAllow,
  expiresAt: 1_000_000,
});

const buttons = () => [...document.querySelectorAll("button")] as HTMLButtonElement[];
const byText = (t: string) =>
  buttons().find((b) => b.textContent?.includes(t)) as HTMLButtonElement;
const flush = () => new Promise((r) => setTimeout(r, 0));

function boot() {
  document.body.innerHTML = '<header><p id="status"></p></header><main id="app"></main>';
  start({ doc: document, url: "wss://relay.example/ws", WebSocketImpl: WS, now: () => 0 });
}

async function signIn() {
  const input = document.querySelector("input") as HTMLInputElement;
  input.value = "tok";
  (document.querySelector("form") as HTMLFormElement).dispatchEvent(
    new Event("submit", { cancelable: true }),
  );
  const ws = FakeSocket.last;
  ws.serverOpen();
  ws.serverSend({ type: "ready", userId: "u" });
  ws.serverSend({
    type: "computers",
    computers: [{ computerId: "m", name: "Work Mac", online: true, lastSeen: 1 }],
  });
  return ws;
}

describe("the page", () => {
  beforeEach(boot);
  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("signs in with a token, empties the field, and keeps the token off the page", async () => {
    const input = document.querySelector("input") as HTMLInputElement;
    expect(input.type).toBe("password");
    const ws = await signIn();
    expect(input.value).toBe("");
    expect(ws.sent[0]).toMatchObject({ type: "hello", token: "tok" });
    expect(document.body.textContent).not.toContain("tok​");
    expect(document.querySelector("form")).toBeNull();
    expect(byText("Work Mac")).toBeTruthy();
  });

  it("shows the board and approvals after a computer is picked", async () => {
    const ws = await signIn();
    byText("Work Mac").click();
    expect(ws.sent.at(-1)).toEqual({ type: "watch", computerId: "m" });
    ws.serverSend({
      type: "snapshot",
      computerId: "m",
      seq: 1,
      cards: [card("s1", "fix the build")],
    });
    ws.serverSend({ type: "approvals", computerId: "m", items: [approval("ap1")] });
    expect(document.body.textContent).toContain("fix the build");
    expect(document.body.textContent).toContain("Bash: cargo test");
  });

  it("approves, denies, stops and kills with the right commands, and says what happened", async () => {
    const ws = await signIn();
    byText("Work Mac").click();
    ws.serverSend({ type: "snapshot", computerId: "m", seq: 1, cards: [card("s1", "t")] });
    ws.serverSend({ type: "approvals", computerId: "m", items: [approval("ap1")] });
    const sentCommands = () => ws.sent.filter((m) => m.type === "command").map((m) => m.command);

    byText("Approve once").click();
    const first = ws.sent.filter((m) => m.type === "command")[0] as { id: string };
    ws.serverSend({ type: "command_result", id: first.id, computerId: "m", ok: true });
    await flush();
    expect(document.getElementById("status")?.textContent).toBe("Approved once.");

    byText("Deny").click();
    byText("Stop").click();
    byText("Kill").click();
    expect(sentCommands()).toEqual([
      { kind: "approve", approvalId: "ap1" },
      { kind: "deny", approvalId: "ap1" },
      { kind: "stop", sessionId: "s1" },
      { kind: "kill", sessionId: "s1" },
    ]);
  });

  it("will not offer to approve a request that can only be denied", async () => {
    const ws = await signIn();
    byText("Work Mac").click();
    ws.serverSend({ type: "snapshot", computerId: "m", seq: 1, cards: [] });
    ws.serverSend({ type: "approvals", computerId: "m", items: [approval("ap2", false)] });
    expect(byText("Approve once").disabled).toBe(true);
    expect(document.body.textContent).toContain("can only be denied");
    expect(byText("Deny").disabled).toBe(false);
  });

  it("shows why a command was refused", async () => {
    const ws = await signIn();
    byText("Work Mac").click();
    ws.serverSend({ type: "snapshot", computerId: "m", seq: 1, cards: [card("s1", "t")] });
    byText("Stop").click();
    const sent = ws.sent.find((m) => m.type === "command") as { id: string };
    ws.serverSend({
      type: "command_result",
      id: sent.id,
      computerId: "m",
      ok: false,
      reason: "rate limited",
    });
    await flush();
    expect(document.getElementById("status")?.textContent).toBe("Not done: rate limited");
  });

  it("makes the kill switch ask twice", async () => {
    const ws = await signIn();
    byText("Work Mac").click();
    ws.serverSend({ type: "snapshot", computerId: "m", seq: 1, cards: [] });
    byText("Stop everything").click();
    expect(
      ws.sent.some((m) => (m.command as { kind?: string } | undefined)?.kind === "stop_all"),
    ).toBe(false);
    byText("Really stop").click();
    expect(
      ws.sent.some((m) => (m.command as { kind?: string } | undefined)?.kind === "stop_all"),
    ).toBe(true);
  });

  it("never turns agent-written text into markup", async () => {
    const ws = await signIn();
    byText("Work Mac").click();
    const evil = '<img src=x onerror="alert(1)"><script>alert(2)</script>';
    ws.serverSend({ type: "snapshot", computerId: "m", seq: 1, cards: [card("s1", evil)] });
    ws.serverSend({
      type: "approvals",
      computerId: "m",
      items: [{ ...approval("ap1"), action: evil, tool: evil }],
    });
    expect(document.querySelector("main img")).toBeNull();
    expect(document.querySelector("main script")).toBeNull();
    expect(document.body.textContent).toContain("<img src=x");
  });

  it("returns to the sign-in form with the reason when the relay closes", async () => {
    const ws = await signIn();
    ws.serverClose(4403);
    expect(document.getElementById("status")?.textContent).toContain("two-factor");
    expect(document.querySelector("input")).toBeTruthy();
  });
});
