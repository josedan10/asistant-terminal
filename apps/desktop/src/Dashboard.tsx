import type { Overview } from "./daemon.ts";

const mb = (bytes: number) => `${(bytes / (1024 * 1024)).toFixed(1)} MB`;

export function Dashboard({ overview }: { overview: Overview }) {
  const { online, version, running, sessions, live, error } = overview;
  return (
    <main className="flex min-h-screen flex-col gap-4 bg-neutral-950 p-6 text-neutral-100">
      <header className="flex items-baseline justify-between">
        <h1 className="text-2xl font-semibold tracking-tight">Rook Mission Control</h1>
        <p
          role="status"
          className={online ? "text-sm text-emerald-400" : "text-sm text-neutral-400"}
        >
          {online
            ? `Daemon online · v${version ?? "?"} · ${running} running`
            : "Daemon offline. Start it with rookd run."}
        </p>
      </header>
      {error && (
        <p role="alert" className="text-sm text-red-400">
          {error}
        </p>
      )}
      {online && sessions.length === 0 && (
        <p className="text-sm text-neutral-400">No sessions yet.</p>
      )}
      {sessions.length > 0 && (
        <table className="w-full text-left text-sm">
          <thead className="text-neutral-400">
            <tr>
              <th className="py-1">Session</th>
              <th>Agent</th>
              <th>State</th>
              <th>Task</th>
              <th>Memory</th>
              <th>Profile</th>
            </tr>
          </thead>
          <tbody>
            {sessions.map((s) => {
              const l = live.get(s.id);
              return (
                <tr key={s.id} className="border-t border-neutral-800">
                  <td className="py-1 font-mono">{s.id}</td>
                  <td>{s.agent}</td>
                  <td>{s.state}</td>
                  <td>{s.task ?? ""}</td>
                  <td>{l ? mb(l.rssBytes) : ""}</td>
                  <td>{l ? (l.isolated ? "isolated" : "not isolated") : ""}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </main>
  );
}
