/** Whether Claude Code adds its `Co-Authored-By` trailer to the commits it makes. */
export function CoauthorSettings({
  coauthor,
  onChange,
}: {
  coauthor: boolean;
  onChange: (coauthor: boolean) => void;
}) {
  return (
    <label
      className="flex items-center gap-2 text-sm text-hud-dim"
      title="Claude Code adds a Co-Authored-By line to the commits it makes. Applies to sessions started from now on."
    >
      <input
        type="checkbox"
        checked={coauthor}
        onChange={(e) => onChange(e.target.checked)}
        aria-label="Co-author commits"
      />
      Co-author commits
    </label>
  );
}
