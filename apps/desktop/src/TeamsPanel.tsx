import { type FormEvent, useEffect, useState } from "react";
import {
  type AdapterId,
  type LauncherApi,
  type Models,
  NO_MODELS,
  tauriLauncher,
} from "./launcher.ts";
import {
  STAGE_AGENTS,
  STAGE_ROLES,
  type StageRole,
  type Team,
  type TeamsApi,
  tauriTeams,
} from "./teams.ts";

const ENDED = new Set(["done", "failed", "stopped"]);

/**
 * Teams of agents on one goal: start one in the current project, see who takes each role, switch
 * an agent or model for a role that has not started, and stop a team. Lists refresh on a timer;
 * a list that cannot be read keeps the last one, and only a person's action shows an error.
 */
export function TeamsPanel({
  cwd,
  api = tauriTeams,
  launcher = tauriLauncher,
  every = 2000,
}: {
  /** The project a new team works in (a git repository). */
  cwd: string;
  api?: TeamsApi;
  launcher?: Pick<LauncherApi, "models">;
  every?: number;
}) {
  const [teams, setTeams] = useState<Team[]>([]);
  const [models, setModels] = useState<Models>(NO_MODELS);
  const [goal, setGoal] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let gone = false;
    const refresh = () =>
      api
        .list()
        .then((list) => !gone && setTeams(list))
        .catch(() => undefined);
    void refresh();
    const timer = setInterval(refresh, every);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  }, [api, every]);

  useEffect(() => {
    let gone = false;
    launcher
      .models()
      .then((m) => !gone && setModels(m))
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [launcher]);

  const replace = (team: Team) => setTeams((cur) => cur.map((t) => (t.id === team.id ? team : t)));
  const act = async (work: () => Promise<Team>) => {
    setError(null);
    try {
      replace(await work());
    } catch (e) {
      setError(String(e));
    }
  };

  const start = async (e: FormEvent) => {
    e.preventDefault();
    if (busy || goal.trim() === "" || cwd === "") return;
    setBusy(true);
    setError(null);
    try {
      const team = await api.start(goal.trim(), cwd);
      setTeams((cur) => [team, ...cur]);
      setGoal("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section aria-label="teams" className="flex flex-col gap-3 p-4">
      <h2 className="font-hud text-[11px] tracking-[0.2em] text-hud-cyan">TEAMS</h2>
      <form aria-label="start team" onSubmit={(e) => void start(e)} className="flex flex-col gap-1">
        <textarea
          aria-label="team goal"
          value={goal}
          rows={2}
          onChange={(e) => setGoal(e.target.value)}
          placeholder="A goal for a team of agents…"
          className="resize-none border border-hud-line bg-hud-panel px-2 py-1 text-sm text-hud-ice"
        />
        <div className="flex items-center gap-2 text-xs text-hud-dim">
          <button
            type="submit"
            disabled={busy || goal.trim() === "" || cwd === ""}
            className="border border-hud-cyan/60 px-2 py-0.5 text-hud-cyan hover:bg-hud-cyan/10 disabled:opacity-40"
          >
            Start team
          </button>
          <span>
            {cwd === ""
              ? "Choose a project directory first."
              : `Works in ${cwd} on its own branch.`}
          </span>
        </div>
      </form>
      {error && (
        <p role="alert" className="text-xs text-hud-red">
          {error}
        </p>
      )}
      {teams.length === 0 ? (
        <p className="text-xs text-hud-dim">No teams yet.</p>
      ) : (
        <ul aria-label="team list" className="flex flex-col gap-3">
          {teams.map((team) => (
            <TeamCard
              key={team.id}
              team={team}
              models={models}
              onRole={(role, agent, model) =>
                void act(() => api.setRole(team.id, role, agent, model))
              }
              onStop={() => void act(() => api.stop(team.id))}
            />
          ))}
        </ul>
      )}
    </section>
  );
}

function TeamCard({
  team,
  models,
  onRole,
  onStop,
}: {
  team: Team;
  models: Models;
  onRole: (role: StageRole, agent: string | null, model: string | null) => void;
  onStop: () => void;
}) {
  const ended = ENDED.has(team.status);
  return (
    <li
      aria-label={`team ${team.id}`}
      className="border border-hud-line bg-hud-panel/60 p-2 text-sm"
    >
      <header className="flex items-center gap-2">
        <span className="font-hud text-[10px] tracking-[0.15em] text-hud-gold uppercase">
          {team.status}
        </span>
        <span className="truncate text-hud-ice">{team.goal}</span>
        {!ended && (
          <button
            type="button"
            onClick={onStop}
            className="ml-auto text-xs text-hud-dim hover:text-hud-red"
          >
            Stop team
          </button>
        )}
      </header>
      <p className="text-xs text-hud-dim">
        {team.profile} profile · {team.reason}
      </p>
      {team.detail && <p className="text-xs text-hud-gold">{team.detail}</p>}
      <ol aria-label="stages" className="mt-2 flex flex-col gap-1">
        {STAGE_ROLES.map((role) => (
          <RoleRow
            key={role}
            role={role}
            team={team}
            models={models}
            locked={ended || team.stages.some((s) => s.role === role)}
            onRole={onRole}
          />
        ))}
      </ol>
    </li>
  );
}

function RoleRow({
  role,
  team,
  models,
  locked,
  onRole,
}: {
  role: StageRole;
  team: Team;
  models: Models;
  locked: boolean;
  onRole: (role: StageRole, agent: string | null, model: string | null) => void;
}) {
  const lines = team.roles.filter((l) => l.role === role);
  const line = lines[0];
  const stage = team.stages.find((s) => s.role === role);
  const agent = line?.agent ?? null;
  const model = line?.model ?? null;
  const choices: AdapterId[] = [...STAGE_AGENTS];
  return (
    <li className="flex flex-wrap items-center gap-2 text-xs">
      <span className="w-16 font-hud text-[10px] tracking-[0.15em] text-hud-cyan uppercase">
        {role}
      </span>
      <span className="text-hud-ice">
        {agent ?? "no candidate"}
        {model ? ` · ${model}` : ""}
      </span>
      {line && <span className="text-hud-dim">({line.source})</span>}
      {stage && <span className="text-hud-dim">stage {stage.state}</span>}
      {!locked && (
        <>
          <select
            aria-label={`${role} agent`}
            value={line?.source === "chosen" && agent ? agent : ""}
            onChange={(e) => onRole(role, e.target.value || null, null)}
            className="border border-hud-line bg-hud-panel px-1 py-0.5 text-hud-ice"
          >
            <option value="">Routed choice</option>
            {choices.map((a) => (
              <option key={a} value={a}>
                {a}
              </option>
            ))}
          </select>
          {agent && agent !== "grok" && (
            <select
              aria-label={`${role} model`}
              value={model ?? ""}
              onChange={(e) => onRole(role, agent, e.target.value || null)}
              className="border border-hud-line bg-hud-panel px-1 py-0.5 text-hud-ice"
            >
              <option value="">Agent default</option>
              {models[agent as AdapterId].map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label}
                </option>
              ))}
            </select>
          )}
        </>
      )}
    </li>
  );
}
