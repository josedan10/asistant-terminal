import { useCallback, useEffect, useState } from "react";
import type { AccountApi, AccountConfig, Device, Enrollment, Pairing, Stage } from "./account.ts";

const input = "rounded border border-neutral-700 bg-neutral-950 px-2 py-1 text-sm text-neutral-100";
const ghost =
  "self-start rounded border border-neutral-600 px-2 py-1 text-xs text-neutral-200 hover:bg-neutral-800 disabled:opacity-50";
const solid =
  "self-start rounded bg-emerald-600 px-3 py-1 text-white hover:bg-emerald-500 disabled:opacity-50";

const when = (iso?: string) => (iso ? new Date(iso).toLocaleString() : "never");

/**
 * Account: sign in with GitHub and an authenticator code, pair this computer in one step, pair
 * another one with a code, and see or revoke your computers. Nothing secret is kept here: the
 * session lives in the app's Rust side and the page holds only what is shown.
 */
export function AccountPanel({
  api,
  config,
  relayUrl,
  onPaired,
}: {
  api: AccountApi;
  config: AccountConfig | null;
  /** The relay address typed in the Remote access menu, used to pair this computer. */
  relayUrl: string;
  onPaired?: () => void;
}) {
  const [stage, setStage] = useState<Stage>("signed_out");
  const [enrollment, setEnrollment] = useState<Enrollment | undefined>();
  const [code, setCode] = useState("");
  const [devices, setDevices] = useState<Device[]>([]);
  const [name, setName] = useState("");
  const [pairing, setPairing] = useState<Pairing | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [kept, setKept] = useState(false);
  const [busy, setBusy] = useState(false);
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadDevices = useCallback(async () => {
    try {
      setDevices(await api.devices());
    } catch (e) {
      setError(String(e));
    }
  }, [api]);

  // The app may already be signed in (the page was reloaded), or the last launch may have left a
  // session in the keychain: ask once, and pick it up if it is still good.
  useEffect(() => {
    let live = true;
    (async () => {
      try {
        let s = await api.stage();
        if (s === "signed_out" && config) s = await api.resume(config);
        if (!live) return;
        setStage(s);
        if (s === "signed_in") {
          setKept(await api.remembered());
          await loadDevices();
        }
      } catch (e) {
        if (live) setError(String(e));
      }
    })();
    return () => {
      live = false;
    };
  }, [api, config, loadDevices]);

  const guard = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const signIn = async () => {
    if (!config) return;
    setWaiting(true);
    await guard(async () => {
      const step = await api.signIn(config);
      setEnrollment(step.enrollment);
      setStage(step.stage);
    });
    setWaiting(false);
  };

  const verify = (e: React.FormEvent) => {
    e.preventDefault();
    const c = code.trim();
    setCode("");
    void guard(async () => {
      const s = await api.verify(c);
      setStage(s);
      if (s === "signed_in") {
        setEnrollment(undefined);
        setKept(await api.remembered());
        await loadDevices();
      }
    });
  };

  const signOut = () =>
    guard(async () => {
      await api.signOut();
      setStage("signed_out");
      setKept(false);
      setDevices([]);
      setPairing(null);
      setEnrollment(undefined);
    });

  const pairThis = () =>
    guard(async () => {
      await api.pairThisComputer(relayUrl.trim(), name.trim() || "This computer");
      onPaired?.();
      await loadDevices();
    });

  const pairOther = () =>
    guard(async () => {
      setPairing(await api.createPairing(name.trim() || "New computer"));
      await loadDevices();
    });

  const revoke = (id: string) => {
    if (confirm !== id) {
      setConfirm(id);
      return;
    }
    setConfirm(null);
    void guard(async () => {
      await api.revoke(id);
      await loadDevices();
    });
  };

  return (
    <section aria-label="Account">
      <h3 className="mb-1 text-xs font-medium tracking-wide text-neutral-400 uppercase">Account</h3>
      {stage === "signed_out" &&
        (config ? (
          <div className="flex flex-col gap-2">
            <button type="button" disabled={busy} onClick={() => void signIn()} className={solid}>
              Sign in with GitHub
            </button>
            {waiting && (
              <p role="status" className="text-xs text-neutral-400">
                Finish signing in in your browser, then come back here.
              </p>
            )}
          </div>
        ) : (
          <p className="text-xs text-neutral-500">
            Sign-in is not set up in this build. Put VITE_SUPABASE_URL and VITE_SUPABASE_ANON_KEY
            (both public) in a .env.local file and restart.
          </p>
        ))}
      {stage === "needs_code" && (
        <form onSubmit={verify} className="flex flex-col gap-2">
          {enrollment && (
            <div className="text-xs text-neutral-300">
              <p>Add Rook to your authenticator app (one time only):</p>
              <p className="mt-1 font-mono select-all">Secret: {enrollment.secret}</p>
              <p className="mt-1 break-all text-neutral-500 select-all">
                Or open: {enrollment.uri}
              </p>
            </div>
          )}
          <label className="flex flex-col gap-1 text-xs text-neutral-400">
            Six-digit code
            <input
              value={code}
              onChange={(e) => setCode(e.target.value)}
              inputMode="numeric"
              autoComplete="one-time-code"
              maxLength={6}
              spellCheck={false}
              className={input}
            />
          </label>
          <button type="submit" disabled={busy || code.trim().length !== 6} className={solid}>
            Verify
          </button>
        </form>
      )}
      {stage === "signed_in" && (
        <div className="flex flex-col gap-2">
          <p className="text-xs text-neutral-500">
            {kept
              ? "You stay signed in on this computer (kept in your system keychain). Sign out to forget it."
              : "The system keychain would not keep the sign-in, so you will sign in again next time."}
          </p>
          <label className="flex flex-col gap-1 text-xs text-neutral-400">
            Name for the computer to pair
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="e.g. Work Mac"
              maxLength={64}
              spellCheck={false}
              autoComplete="off"
              className={input}
            />
          </label>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              disabled={busy || relayUrl.trim() === ""}
              title={relayUrl.trim() === "" ? "Fill in the relay address first" : undefined}
              onClick={() => void pairThis()}
              className={solid}
            >
              Pair this computer
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => void pairOther()}
              className={ghost}
            >
              Pair another computer
            </button>
          </div>
          {pairing && (
            <div className="rounded border border-neutral-700 p-2 text-xs text-neutral-300">
              <p>
                Enter this code on the other computer. It works once, until{" "}
                {when(pairing.expiresAt)}.
              </p>
              <p className="mt-1 font-mono break-all select-all">{pairing.code}</p>
              <button type="button" onClick={() => setPairing(null)} className="mt-1 underline">
                Hide
              </button>
            </div>
          )}
          <ul className="flex flex-col gap-1 text-xs" aria-label="Your computers">
            {devices.length === 0 && <li className="text-neutral-500">No computers yet.</li>}
            {devices.map((d) => (
              <li key={d.id} className="flex flex-wrap items-baseline gap-x-2 text-neutral-300">
                <span className="font-medium">{d.name}</span>
                <span className="text-neutral-500">
                  {d.revokedAt ? `revoked ${when(d.revokedAt)}` : `last seen ${when(d.lastSeen)}`}
                </span>
                {!d.revokedAt && (
                  <button
                    type="button"
                    disabled={busy}
                    aria-label={`Revoke ${d.name}`}
                    onClick={() => revoke(d.id)}
                    className="ml-auto text-neutral-400 underline hover:text-white disabled:opacity-50"
                  >
                    {confirm === d.id ? "Really revoke?" : "Revoke"}
                  </button>
                )}
              </li>
            ))}
          </ul>
          <button type="button" disabled={busy} onClick={() => void signOut()} className={ghost}>
            Sign out
          </button>
        </div>
      )}
      {error && (
        <p role="alert" className="mt-1 text-xs text-red-400">
          {error}
        </p>
      )}
    </section>
  );
}
