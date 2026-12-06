export const GROUPS: { title: string; rows: [string, string][] }[] = [
  {
    title: "Sessions",
    rows: [
      ["j  k  ↓ ↑", "Next and previous session"],
      ["4j", "Move by a count"],
      ["gg  G", "First and last session"],
      ["0", "First session"],
      ["Ctrl-d  Ctrl-u", "Move by 8"],
      ["Ctrl-f  Ctrl-b", "Move by 16"],
      ["l  Enter  →", "Open the current session"],
      ["h  Esc  ←", "Close the session"],
    ],
  },
  {
    title: "Panes",
    rows: [
      ["Ctrl-w l  Ctrl-w h", "Open or close the side pane"],
      ["Ctrl-w w", "Switch pane"],
      ["Ctrl-w <  Ctrl-w >", "Widen the session list, or give that space to the chat"],
      ["Ctrl-w =", "Reset the session list"],
    ],
  },
  {
    title: "Chat",
    rows: [
      ["⌘L", "Add the highlighted text to the next message"],
      ["Enter", "Send the message"],
      ["Shift+Enter", "New line in the message"],
    ],
  },
  {
    title: "Teams",
    rows: [["+  -", "Zoom the teams canvas in and out"]],
  },
  {
    title: "Anywhere",
    rows: [
      ["⌘K", "Command bar"],
      ["?", "Show or hide these keys"],
    ],
  },
];

/** Every shortcut, grouped. Esc or ? closes it. */
export function ShortcutHelp({ onClose }: { onClose: () => void }) {
  return (
    <dialog
      open
      aria-label="keyboard shortcuts"
      className="fixed inset-0 z-30 m-auto max-h-[80vh] w-[32rem] max-w-[92vw] overflow-auto border border-hud-line bg-hud-bg p-4 text-hud-ice shadow-xl"
    >
      <header className="mb-3 flex items-center justify-between">
        <h2 className="font-hud text-sm uppercase tracking-[0.2em] text-hud-cyan">Keys</h2>
        <button
          type="button"
          onClick={onClose}
          aria-label="close keys"
          className="px-2 text-hud-dim hover:text-hud-ice"
        >
          ×
        </button>
      </header>
      {GROUPS.map((g) => (
        <section key={g.title} aria-label={g.title} className="mb-3">
          <h3 className="mb-1 font-hud text-[10px] uppercase tracking-[0.2em] text-hud-dim">
            {g.title}
          </h3>
          <table className="w-full text-left text-sm">
            <tbody>
              {g.rows.map(([keys, what]) => (
                <tr key={keys} className="border-t border-hud-line">
                  <th className="w-40 py-1 pr-4 font-hud text-xs font-normal text-hud-cyan">
                    {keys}
                  </th>
                  <td className="py-1 text-hud-dim">{what}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      ))}
    </dialog>
  );
}
