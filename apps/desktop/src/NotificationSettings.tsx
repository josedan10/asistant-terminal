import { useState } from "react";
import { type Kind, type Notifier, type Prefs, tauriNotifier } from "./notifications.ts";

const LABELS: [Kind, string][] = [
  ["approval", "An agent needs approval"],
  ["finished", "A session finished"],
  ["errored", "A session failed"],
];

/** Opt-in OS notifications. The system permission is asked for only when a kind is turned on. */
export function NotificationSettings({
  prefs,
  onChange,
  notifier = tauriNotifier,
}: {
  prefs: Prefs;
  onChange: (next: Prefs) => void;
  notifier?: Notifier;
}) {
  const [blocked, setBlocked] = useState(false);
  const toggle = async (kind: Kind, on: boolean) => {
    if (on && !(await notifier.granted()) && !(await notifier.request())) {
      setBlocked(true);
      return;
    }
    setBlocked(false);
    onChange({ ...prefs, [kind]: on });
  };
  return (
    <details className="relative text-sm">
      <summary className="cursor-pointer rounded px-2 py-1 text-neutral-300 hover:text-white">
        Notifications
      </summary>
      <div className="absolute right-0 z-10 mt-1 flex w-64 flex-col gap-1 rounded border border-neutral-700 bg-neutral-900 p-3">
        {LABELS.map(([kind, label]) => (
          <label key={kind} className="flex items-center gap-2 text-neutral-200">
            <input
              type="checkbox"
              checked={prefs[kind]}
              onChange={(e) => void toggle(kind, e.target.checked)}
            />
            {label}
          </label>
        ))}
        <p className="text-xs text-neutral-500">Only while Rook is in the background.</p>
        {blocked && (
          <p role="alert" className="text-xs text-red-400">
            Notifications are blocked. Allow Rook in your system notification settings.
          </p>
        )}
      </div>
    </details>
  );
}
