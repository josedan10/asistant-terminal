/** Turns click-to-open and pane dragging on or off. Keys keep working either way. */
export function InteractionSettings({
  mouse,
  onChange,
}: {
  mouse: boolean;
  onChange: (mouse: boolean) => void;
}) {
  return (
    <label
      className="flex items-center gap-2 text-sm text-hud-dim"
      title="Open sessions and drag pane edges with the pointer"
    >
      <input
        type="checkbox"
        checked={mouse}
        onChange={(e) => onChange(e.target.checked)}
        aria-label="Mouse opens sessions and drags pane edges"
      />
      Mouse
    </label>
  );
}
