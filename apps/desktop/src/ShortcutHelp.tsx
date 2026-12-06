const ROWS: [string, string][] = [
  ["j  k  ↓ ↑", "Next and previous session"],
  ["4j", "Move by a count"],
  ["gg  G", "First and last session"],
  ["0", "First session"],
  ["Ctrl-d  Ctrl-u", "Move by 8"],
  ["Ctrl-f  Ctrl-b", "Move by 16"],
  ["l  Enter  →", "Open the current session"],
  ["h  Esc  ←", "Close the session"],
  ["Ctrl-w l  Ctrl-w h", "Open or close the side pane"],
  ["Ctrl-w w", "Switch pane"],
  ["Ctrl-w <  Ctrl-w >", "Widen the session list, or give that space to the chat"],
  ["Ctrl-w =", "Reset the session list"],
  ["?", "Show or hide these keys"],
  ["⌘K", "Command bar"],
];

/** The motions that drive the board. Esc or ? closes it. */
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
      <table className="w-full text-left text-sm">
        <tbody>
          {ROWS.map(([keys, what]) => (
            <tr key={keys} className="border-t border-hud-line">
              <th className="py-1 pr-4 font-hud text-xs font-normal text-hud-cyan">{keys}</th>
              <td className="py-1 text-hud-dim">{what}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </dialog>
  );
}
