import { useEffect, useMemo, useRef, useState } from "react";
import { type Command, filter } from "./commands.ts";

/** ⌘K: type to narrow, arrows to move, Enter to run, Escape to close. */
export function CommandBar({
  commands,
  onClose,
}: {
  commands: readonly Command[];
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const shown = useMemo(() => filter(commands, query), [commands, query]);
  useEffect(() => input.current?.focus(), []);
  const run = (c: Command | undefined) => {
    if (!c) return;
    onClose();
    c.run();
  };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((a) => Math.min(shown.length - 1, a + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((a) => Math.max(0, a - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      run(shown[active]);
    }
  };
  return (
    <dialog
      open
      aria-label="command bar"
      className="fixed inset-x-0 top-24 z-20 m-auto w-[34rem] max-w-[90vw] rounded border border-neutral-700 bg-neutral-950 p-2 text-neutral-100 shadow-xl"
    >
      <input
        ref={input}
        aria-label="command"
        value={query}
        placeholder="Type a command"
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(0);
        }}
        onKeyDown={onKey}
        className="w-full rounded bg-neutral-900 px-3 py-2 text-sm outline-none"
      />
      <ul className="mt-1 flex max-h-72 flex-col overflow-auto">
        {shown.map((c, i) => (
          <li key={c.id}>
            <button
              type="button"
              aria-current={i === active}
              onClick={() => run(c)}
              onMouseEnter={() => setActive(i)}
              className={`w-full truncate rounded px-3 py-1.5 text-left text-sm ${i === active ? "bg-neutral-800 text-white" : "text-neutral-300"}`}
            >
              {c.label}
            </button>
          </li>
        ))}
        {shown.length === 0 && <li className="px-3 py-2 text-sm text-neutral-500">No match.</li>}
      </ul>
    </dialog>
  );
}
