import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AccountPanel } from "./AccountPanel.tsx";
import type { AccountApi, Device, Stage } from "./account.ts";

const config = { supabaseUrl: "https://abc.supabase.co", anonKey: "anon" };
const mac: Device = { id: "d1", name: "Work Mac", createdAt: "2026-12-01T10:00:00Z" };
const old: Device = { id: "d0", name: "Old PC", revokedAt: "2026-11-03T10:00:00Z" };

function api(over: Partial<AccountApi> = {}): AccountApi {
  return {
    stage: vi.fn(async (): Promise<Stage> => "signed_out"),
    signIn: vi.fn(async () => ({ stage: "needs_code" as Stage })),
    verify: vi.fn(async (): Promise<Stage> => "signed_in"),
    resume: vi.fn(async (): Promise<Stage> => "signed_out"),
    remembered: vi.fn(async () => true),
    signOut: vi.fn(async () => {}),
    devices: vi.fn(async () => [mac, old]),
    revoke: vi.fn(async () => true),
    createPairing: vi.fn(async () => ({
      code: "rkp_onetimecode",
      expiresAt: "2026-12-05T12:00:00Z",
    })),
    pairThisComputer: vi.fn(async () => {}),
    ...over,
  };
}

const show = async (
  a: AccountApi,
  cfg: typeof config | null = config,
  relay = "wss://relay.example",
) => {
  const onPaired = vi.fn();
  render(<AccountPanel api={a} config={cfg} relayUrl={relay} onPaired={onPaired} />);
  await act(async () => {});
  return onPaired;
};
const click = async (name: string | RegExp) => {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name }));
  });
};
afterEach(cleanup);

describe("AccountPanel", () => {
  it("says how to set up sign-in when the build has no settings, and offers no button", async () => {
    await show(api(), null);
    expect(screen.getByText(/VITE_SUPABASE_URL/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Sign in/ })).toBeNull();
  });

  it("picks up the session the last launch kept, without asking for GitHub or a code", async () => {
    const a = api({ resume: vi.fn(async (): Promise<Stage> => "signed_in") });
    await show(a);
    expect(a.resume).toHaveBeenCalledWith(config);
    expect(screen.getByText("Work Mac")).toBeTruthy();
    expect(screen.getByText(/You stay signed in on this computer/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Sign in with GitHub" })).toBeNull();
  });

  it("stays signed out when nothing valid was kept, and does not try without settings", async () => {
    const a = api();
    await show(a);
    expect(a.resume).toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Sign in with GitHub" })).toBeTruthy();
    cleanup();
    const b = api();
    await show(b, null);
    expect(b.resume).not.toHaveBeenCalled();
  });

  it("does not resume when the app is already signed in", async () => {
    const a = api({ stage: vi.fn(async (): Promise<Stage> => "signed_in") });
    await show(a);
    expect(a.resume).not.toHaveBeenCalled();
  });

  it("says plainly when the keychain would not keep the sign-in", async () => {
    const a = api({
      stage: vi.fn(async (): Promise<Stage> => "signed_in"),
      remembered: vi.fn(async () => false),
    });
    await show(a);
    expect(screen.getByText(/keychain would not keep the sign-in/)).toBeTruthy();
  });

  it("reports an unreachable server when resuming, and still offers sign-in", async () => {
    const a = api({
      resume: vi.fn(async () => {
        throw new Error("could not reach the sign-in server");
      }),
    });
    await show(a);
    expect(screen.getByRole("alert").textContent).toContain("could not reach");
    expect(screen.getByRole("button", { name: "Sign in with GitHub" })).toBeTruthy();
  });

  it("signs in with GitHub, then asks for the authenticator code", async () => {
    const a = api({
      signIn: vi.fn(async () => ({ stage: "needs_code" as Stage })),
    });
    await show(a);
    await click("Sign in with GitHub");
    expect(a.signIn).toHaveBeenCalledWith(config);
    const input = screen.getByLabelText("Six-digit code") as HTMLInputElement;
    expect(input.autocomplete).toBe("one-time-code");
    const verify = screen.getByRole("button", { name: "Verify" }) as HTMLButtonElement;
    expect(verify.disabled).toBe(true);
    fireEvent.change(input, { target: { value: " 123456 " } });
    await act(async () => {
      fireEvent.click(verify);
    });
    expect(a.verify).toHaveBeenCalledWith("123456");
    expect(screen.queryByLabelText("Six-digit code")).toBeNull();
    expect(screen.getByText("Work Mac")).toBeTruthy();
  });

  it("shows the authenticator secret on a first sign-in, as text only", async () => {
    const a = api({
      signIn: vi.fn(async () => ({
        stage: "needs_code" as Stage,
        enrollment: { secret: "JBSWY3DP", uri: "otpauth://totp/Rook?secret=JBSWY3DP" },
      })),
    });
    await show(a);
    await click("Sign in with GitHub");
    expect(screen.getByText(/Secret: JBSWY3DP/)).toBeTruthy();
    expect(document.querySelector("img, canvas, svg")).toBeNull();
  });

  it("stays on the code step after a wrong code and reports why", async () => {
    const a = api({
      verify: vi.fn(async () => {
        throw new Error("Invalid TOTP code");
      }),
    });
    await show(a);
    await click("Sign in with GitHub");
    fireEvent.change(screen.getByLabelText("Six-digit code"), { target: { value: "000000" } });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Verify" }));
    });
    expect(screen.getByRole("alert").textContent).toContain("Invalid TOTP code");
    expect(screen.getByLabelText("Six-digit code")).toBeTruthy();
    expect((screen.getByLabelText("Six-digit code") as HTMLInputElement).value).toBe("");
  });

  it("pairs this computer in one step with the relay address, never showing a code", async () => {
    const a = api({ stage: vi.fn(async (): Promise<Stage> => "signed_in") });
    const onPaired = await show(a, config, " wss://relay.example ");
    fireEvent.change(screen.getByLabelText("Name for the computer to pair"), {
      target: { value: " Work Mac " },
    });
    await click("Pair this computer");
    expect(a.pairThisComputer).toHaveBeenCalledWith("wss://relay.example", "Work Mac");
    expect(onPaired).toHaveBeenCalled();
    expect(document.body.textContent).not.toContain("rkp_");
  });

  it("needs the relay address to pair this computer", async () => {
    const a = api({ stage: vi.fn(async (): Promise<Stage> => "signed_in") });
    await show(a, config, "  ");
    expect(
      (screen.getByRole("button", { name: "Pair this computer" }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it("shows a code for another computer once, and can hide it", async () => {
    const a = api({ stage: vi.fn(async (): Promise<Stage> => "signed_in") });
    await show(a);
    await click("Pair another computer");
    expect(a.createPairing).toHaveBeenCalledWith("New computer");
    expect(screen.getByText("rkp_onetimecode")).toBeTruthy();
    await click("Hide");
    expect(screen.queryByText("rkp_onetimecode")).toBeNull();
  });

  it("lists computers, marks revoked ones, and asks twice before revoking", async () => {
    const a = api({ stage: vi.fn(async (): Promise<Stage> => "signed_in") });
    await show(a);
    expect(screen.getByText(/revoked/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Revoke Old PC" })).toBeNull();
    await click("Revoke Work Mac");
    expect(a.revoke).not.toHaveBeenCalled();
    expect(screen.getByText("Really revoke?")).toBeTruthy();
    await click("Revoke Work Mac");
    expect(a.revoke).toHaveBeenCalledWith("d1");
  });

  it("signs out and forgets what it showed", async () => {
    const a = api({ stage: vi.fn(async (): Promise<Stage> => "signed_in") });
    await show(a);
    await click("Sign out");
    expect(a.signOut).toHaveBeenCalled();
    expect(screen.queryByText("Work Mac")).toBeNull();
    expect(screen.getByRole("button", { name: "Sign in with GitHub" })).toBeTruthy();
  });

  it("renders a hostile computer name as plain text", async () => {
    const a = api({
      stage: vi.fn(async (): Promise<Stage> => "signed_in"),
      devices: vi.fn(async () => [{ id: "x", name: "<img src=x onerror=alert(1)>" }]),
    });
    await show(a);
    expect(document.querySelector("img")).toBeNull();
    expect(screen.getByText("<img src=x onerror=alert(1)>")).toBeTruthy();
  });
});
