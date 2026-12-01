import type { SessionCard } from "@rook/protocol";
import { useState } from "react";
import type { Controls } from "./controls.ts";
import { tauriControls } from "./controls.ts";
import { ended } from "./format.ts";

const button =
  "rounded px-2 py-0.5 text-xs text-neutral-300 hover:bg-neutral-700 disabled:opacity-50";

/**
 * Stop, kill (asks twice) and restart for one root session. Subagents have no controls of their
 * own: they live and die with their parent.
 */
export function SessionControls({
  card,
  controls = tauriControls,
  onOpen,
}: {
  card: SessionCard;
  controls?: Controls;
  onOpen: (id: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [confirmKill, setConfirmKill] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (card.parentId) return null;

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    setConfirmKill(false);
    try {
      await work();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex items-center gap-1">
      {!ended(card.state) && (
        <>
          <button
            type="button"
            disabled={busy}
            className={button}
            onClick={() => void run(() => controls.stop(card.id, false))}
          >
            Stop
          </button>
          <button
            type="button"
            disabled={busy}
            className={`${button} ${confirmKill ? "bg-red-600 text-white hover:bg-red-500" : ""}`}
            onClick={() =>
              confirmKill ? void run(() => controls.stop(card.id, true)) : setConfirmKill(true)
            }
          >
            {confirmKill ? "Confirm kill" : "Kill"}
          </button>
        </>
      )}
      {ended(card.state) && (
        <button
          type="button"
          disabled={busy}
          className={button}
          onClick={() =>
            void run(async () => {
              onOpen(await controls.restart(card.id));
            })
          }
        >
          Restart
        </button>
      )}
      {error && (
        <span role="alert" className="text-xs text-red-400">
          {error}
        </span>
      )}
    </div>
  );
}
