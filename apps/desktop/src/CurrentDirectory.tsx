import type { DirectoryPhase, DirectoryStatus } from "./directoryStatus.ts";

/** Branch label for the directory the cursor is on. The path does not wait on git. */
export function branchLabel(
  cwd: string,
  status: DirectoryStatus | undefined,
  phase: DirectoryPhase,
): string {
  if (!cwd) return "—";
  if (!status) return phase === "failed" ? "Unavailable" : "Checking…";
  if (!status.git) return "Not a git repository";
  if (status.detached) return status.branch ? `detached ${status.branch}` : "detached";
  return status.branch ?? "Unknown";
}

export function changesLabel(status: DirectoryStatus | undefined): string {
  if (!status?.git || status.changedFiles === null) return "—";
  const n = status.changedFilesCapped ? `${status.changedFiles}+` : String(status.changedFiles);
  return status.changedFiles === 1 ? `${n} file` : `${n} files`;
}

/** The directory and branch for the session the cursor is on. */
export function CurrentDirectory({
  cwd,
  status,
  phase,
}: {
  cwd: string;
  status?: DirectoryStatus;
  phase: DirectoryPhase;
}) {
  return (
    <section
      aria-label="current directory"
      className="mx-6 mb-3 flex flex-wrap items-end gap-x-8 gap-y-2 border border-hud-line bg-hud-panel/80 px-4 py-3"
    >
      <div className="min-w-0">
        <p className="font-hud text-[10px] uppercase tracking-[0.2em] text-hud-dim">Directory</p>
        <p className="truncate font-hud text-sm text-hud-ice" title={cwd || undefined}>
          {cwd || "No directory yet"}
        </p>
      </div>
      <div>
        <p className="font-hud text-[10px] uppercase tracking-[0.2em] text-hud-dim">Branch</p>
        <p className="font-hud text-sm text-hud-cyan">{branchLabel(cwd, status, phase)}</p>
      </div>
      <div>
        <p className="font-hud text-[10px] uppercase tracking-[0.2em] text-hud-dim">Changes</p>
        <p className="font-hud text-sm text-hud-ice">{changesLabel(status)}</p>
      </div>
    </section>
  );
}
