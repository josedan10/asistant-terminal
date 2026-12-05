import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountApi } from "./account.ts";
import { SyncSettings } from "./SyncSettings.tsx";
import type { AuditEntry, SyncApi, SyncStatus } from "./sync.ts";

const NOW = 1_795_824_000_000;
const off: SyncStatus = { enabled: false, state: "off", since: NOW };
const on: SyncStatus = {
  enabled: true,
  relayUrl: "wss://relay.example/ws",
  state: "online",
  since: NOW - 120_000,
};
const entry = (id: number, over: Partial<AuditEntry> = {}): AuditEntry => ({
  id,
  ts: NOW - 5_000,
  userId: "u",
  commandId: `c${id}`,
  kind: "stop",
  target: `s${id}`,
  ok: true,
  ...over,
});

function api(over: Partial<SyncApi> = {}): SyncApi {
  return {
    status: vi.fn(async () => off),
    enable: vi.fn(async () => {}),
    pair: vi.fn(async () => {}),
    disable: vi.fn(async () => {}),
    audit: vi.fn(async () => ({ entries: [] })),
    projects: vi.fn(async () => ({ projects: [], restricts: false })),
    addProject: vi.fn(async () => {}),
    removeProject: vi.fn(async () => {}),
    ...over,
  };
}

async function open(a: SyncApi) {
  render(<SyncSettings api={a} />);
  const details = screen.getByText("Remote access").closest("details") as HTMLDetailsElement;
  await act(async () => {
    details.open = true;
    details.dispatchEvent(new Event("toggle"));
  });
}

describe("SyncSettings account section", () => {
  beforeEach(() => vi.useFakeTimers({ now: NOW }));
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  const account: AccountApi = {
    stage: vi.fn(async () => "signed_out" as const),
    signIn: vi.fn(async () => ({ stage: "needs_code" as const })),
    verify: vi.fn(async () => "signed_in" as const),
    resume: vi.fn(async () => "signed_out" as const),
    remembered: vi.fn(async () => false),
    signOut: vi.fn(async () => {}),
    devices: vi.fn(async () => []),
    revoke: vi.fn(async () => true),
    createPairing: vi.fn(async () => ({ code: "rkp_x", expiresAt: "t" })),
    pairThisComputer: vi.fn(async () => {}),
  };

  it("appears only when an account is given, and only once the menu is open", async () => {
    render(<SyncSettings api={api()} account={account} accountConfig={null} />);
    await act(async () => {});
    expect(account.stage).not.toHaveBeenCalled();
    const details = screen.getByText("Remote access").closest("details") as HTMLDetailsElement;
    await act(async () => {
      details.open = true;
      details.dispatchEvent(new Event("toggle"));
    });
    expect(screen.getByRole("region", { name: "Account" })).toBeTruthy();
    expect(account.stage).toHaveBeenCalled();
  });

  it("is absent without an account", async () => {
    await open(api());
    expect(screen.queryByRole("region", { name: "Account" })).toBeNull();
  });
});

describe("SyncSettings", () => {
  beforeEach(() => vi.useFakeTimers({ now: NOW }));
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("asks the daemon nothing until it is opened", async () => {
    const a = api();
    render(<SyncSettings api={a} />);
    await act(async () => {});
    expect(a.status).not.toHaveBeenCalled();
    expect(a.audit).not.toHaveBeenCalled();
  });

  it("turns sync on with the relay and token, and forgets the token at once", async () => {
    const a = api();
    await open(a);
    const turnOn = screen.getByRole("button", { name: "Turn on" });
    expect((turnOn as HTMLButtonElement).disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("Relay address"), {
      target: { value: " wss://relay.example " },
    });
    const field = screen.getByLabelText("Device token") as HTMLInputElement;
    expect(field.type).toBe("password");
    fireEvent.change(field, { target: { value: "rkd_secret" } });
    await act(async () => {
      fireEvent.click(turnOn);
    });
    expect(a.enable).toHaveBeenCalledWith("wss://relay.example", "rkd_secret");
    expect((screen.getByLabelText("Device token") as HTMLInputElement).value).toBe("");
    expect(document.body.textContent).not.toContain("rkd_secret");
  });

  it("pairs with a one-time code, trims it, and forgets it at once", async () => {
    const a = api();
    await open(a);
    const button = screen.getByRole("button", { name: "Pair this computer" });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("Relay address"), {
      target: { value: " wss://relay.example " },
    });
    const field = screen.getByLabelText("Pairing code") as HTMLInputElement;
    expect(field.type).toBe("password");
    fireEvent.change(field, { target: { value: "  rkp_onetime  " } });
    await act(async () => {
      fireEvent.click(button);
    });
    expect(a.pair).toHaveBeenCalledWith("wss://relay.example", "rkp_onetime");
    expect(a.enable).not.toHaveBeenCalled();
    expect((screen.getByLabelText("Pairing code") as HTMLInputElement).value).toBe("");
    expect(document.body.textContent).not.toContain("rkp_onetime");
  });

  it("says what went wrong when pairing is refused, without echoing the code", async () => {
    const a = api({
      pair: vi.fn(async () => {
        throw new Error("the relay refused that pairing code");
      }),
    });
    await open(a);
    fireEvent.change(screen.getByLabelText("Relay address"), { target: { value: "x" } });
    fireEvent.change(screen.getByLabelText("Pairing code"), { target: { value: "rkp_nope" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Pair this computer" }));
    });
    const alert = screen.getByRole("alert").textContent ?? "";
    expect(alert).toContain("refused that pairing code");
    expect(alert).not.toContain("rkp_nope");
  });

  it("shows the connection and turns sync off", async () => {
    const a = api({ status: vi.fn(async () => on) });
    await open(a);
    expect(screen.getByText("Online")).toBeTruthy();
    expect(screen.getByText(/wss:\/\/relay.example\/ws/)).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Turn off" }));
    });
    expect(a.disable).toHaveBeenCalled();
  });

  it("says what went wrong when the daemon refuses", async () => {
    const a = api({
      enable: vi.fn(async () => {
        throw new Error("relay URL must use TLS");
      }),
    });
    await open(a);
    fireEvent.change(screen.getByLabelText("Relay address"), { target: { value: "x" } });
    fireEvent.change(screen.getByLabelText("Device token"), { target: { value: "t" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Turn on" }));
    });
    expect(screen.getByRole("alert").textContent).toContain("relay URL must use TLS");
  });

  it("lists remote commands, marks refusals, and pages back", async () => {
    const audit = vi
      .fn()
      .mockResolvedValueOnce({
        entries: [entry(3), entry(2, { ok: false, kind: "approve", reason: "deny-only" })],
        nextBefore: 2,
      })
      .mockResolvedValue({ entries: [entry(1, { kind: "stop_all", target: undefined })] });
    const a = api({ status: vi.fn(async () => on), audit });
    await open(a);
    expect(screen.getByText("refused")).toBeTruthy();
    expect(screen.getByText("deny-only")).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Older" }));
    });
    expect(audit).toHaveBeenLastCalledWith(2);
    expect(screen.getByText("Stopped everything")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Older" })).toBeNull();
  });

  it("shows the last connection problem", async () => {
    const a = api({
      status: vi.fn(async () => ({
        ...on,
        state: "offline" as const,
        lastError: "the relay closed the connection",
      })),
    });
    await open(a);
    expect(screen.getByText(/Offline, retrying/)).toBeTruthy();
    expect(screen.getByText(/the relay closed the connection/)).toBeTruthy();
  });

  it("keeps the status current while open", async () => {
    const a = api();
    await open(a);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(vi.mocked(a.status).mock.calls.length).toBeGreaterThanOrEqual(2);
  });

  it("explains that nothing listed means everything is shared, then lists folders", async () => {
    const projects = vi
      .fn()
      .mockResolvedValueOnce({ projects: [], restricts: false })
      .mockResolvedValue({ projects: [{ id: "api", path: "/work/api" }], restricts: true });
    const a = api({ projects });
    await open(a);
    expect(screen.getByText(/every session is shared/)).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(screen.getByText("api")).toBeTruthy();
    expect(screen.getByText("/work/api")).toBeTruthy();
    expect(screen.getByText(/Only work inside these folders is shared/)).toBeTruthy();
  });

  it("shares a folder under a name and clears the form", async () => {
    const a = api();
    await open(a);
    const share = screen.getByRole("button", { name: "Share folder" }) as HTMLButtonElement;
    expect(share.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("Project name"), { target: { value: " api " } });
    fireEvent.change(screen.getByLabelText("Project folder"), {
      target: { value: " /work/api " },
    });
    await act(async () => {
      fireEvent.click(share);
    });
    expect(a.addProject).toHaveBeenCalledWith("api", "/work/api");
    expect((screen.getByLabelText("Project name") as HTMLInputElement).value).toBe("");
  });

  it("stops sharing a folder", async () => {
    const a = api({
      projects: vi.fn(async () => ({
        projects: [{ id: "api", path: "/work/api" }],
        restricts: true,
      })),
    });
    await open(a);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop sharing api" }));
    });
    expect(a.removeProject).toHaveBeenCalledWith("api");
  });

  it("shows the daemon's reason when a folder is refused", async () => {
    const a = api({
      addProject: vi.fn(async () => {
        throw new Error("that folder does not exist or is not a folder");
      }),
    });
    await open(a);
    fireEvent.change(screen.getByLabelText("Project name"), { target: { value: "x" } });
    fireEvent.change(screen.getByLabelText("Project folder"), { target: { value: "/nope" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Share folder" }));
    });
    expect(screen.getByRole("alert").textContent).toContain("does not exist");
  });
});
