import { useState } from "react";
import type { ModelOption } from "./launcher.ts";

/** The dropdown value that means "let me type an id". */
const OTHER = "\u0000other";

const field =
  "w-full rounded border border-neutral-700 bg-neutral-900 px-2 py-1 text-sm text-neutral-100";

/** An agent's models: its default (`""`), the ones the daemon knows, or an id typed by hand. */
export function ModelSelect({
  choices,
  value,
  onChange,
  label = "Model",
}: {
  choices: readonly ModelOption[];
  value: string;
  onChange: (model: string) => void;
  label?: string;
}) {
  const [typing, setTyping] = useState(false);
  const known = choices.some((m) => m.id === value);
  const selected = typing || (value !== "" && !known) ? OTHER : value;
  return (
    <div className="flex flex-col gap-1">
      <label className="flex flex-col gap-1 text-xs text-neutral-400">
        {label}
        <select
          className={field}
          value={selected}
          onChange={(e) => {
            const v = e.target.value;
            setTyping(v === OTHER);
            onChange(v === OTHER ? "" : v);
          }}
        >
          <option value="">Default (the agent's choice)</option>
          {choices.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label === m.id ? m.id : `${m.label} (${m.id})`}
              {m.source === "recent" ? " · used before" : ""}
            </option>
          ))}
          <option value={OTHER}>Other…</option>
        </select>
      </label>
      {selected === OTHER && (
        <input
          className={field}
          aria-label={`${label} id`}
          value={value}
          placeholder="model id, for example claude-sonnet-5-5"
          onChange={(e) => onChange(e.target.value)}
        />
      )}
    </div>
  );
}
