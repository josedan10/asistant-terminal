import type { SessionCard } from "@rook/protocol";
import { type FormEvent, type MutableRefObject, useEffect, useRef, useState } from "react";
import { tokens } from "./format.ts";
import { clampZoom, ZOOM_MAX, ZOOM_MIN } from "./interaction.ts";
import {
  type AdapterId,
  type LauncherApi,
  type Models,
  NO_MODELS,
  tauriLauncher,
} from "./launcher.ts";
import type { MainKeyHandler } from "./mainFocus.ts";
import { TeamGraph } from "./TeamGraph.tsx";
import {
  STAGE_AGENTS,
  STAGE_ROLES,
  type Stage,
  type StageRole,
  type Team,
  type TeamsApi,
  tauriTeams,
} from "./teams.ts";

const ENDED = new Set(["done", "failed", "stopped"]);
const NO_CARDS: ReadonlyMap<string, SessionCard> = new Map();

/**
 * Every team of agents on one zoomable canvas: start one in the current project, see who takes each role, switch
 * an agent or model for a role that has not started, and stop a team. Lists refresh on a timer;
 * a list that cannot be read keeps the last one, and only a person's action shows an error.
 */
export function TeamsPanel({
  cwd,
  api = tauriTeams,
  launcher = tauriLauncher,
  every = 2000,
  cards = NO_CARDS,
  zoom = ZOOM_MIN,
  onZoom,
  onOpenSession,
  keys,
}: {
  /** The project a new team works in (a git repository). */
  cwd: string;
  api?: TeamsApi;
  launcher?: Pick<LauncherApi, "models">;
  every?: number;
  /** The live board, to show each stage's session next to it. */
  cards?: ReadonlyMap<string, SessionCard>;
  /** 0 is one row per team; 1 opens the focused team in place. */
  zoom?: number;
  onZoom?: (by: 1 | -1) => void;
  /** Open a stage's session. The canvas stays on screen. */
  onOpenSession?: (sessionId: string) => void;
  /** Where the main region's keys go while the team graph is on screen. */
  keys?: MutableRefObject<MainKeyHandler | null>;
}) {
  const [teams, setTeams] = useState<Team[]>([]);
  const [models, setModels] = useState<Models>(NO_MODELS);
  const [goal, setGoal] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const ownKeys = useRef<MainKeyHandler | null>(null);
  const level = clampZoom(zoom);
  const focused = teams.find((t) => t.id === focus)?.id ?? teams[0]?.id ?? null;
  const focusedTeam = teams.find((t) => t.id === focused);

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
      setFocus(team.id);
      setGoal("");
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section aria-label="teams" className="flex flex-col gap-3 p-4">
      <header className="flex items-center gap-2">
        <h2 className="font-hud text-[11px] tracking-[0.2em] text-hud-cyan">TEAMS</h2>
        <span className="ml-auto flex items-center gap-1 text-xs text-hud-dim">
          <button
            type="button"
            aria-label="zoom out"
            disabled={level <= ZOOM_MIN}
            onClick={() => onZoom?.(-1)}
            className="border border-hud-line px-1.5 hover:text-hud-ice disabled:opacity-40"
          >
            −
          </button>
          <span>{level >= 1 ? "detail" : "overview"}</span>
          <button
            type="button"
            aria-label="zoom in"
            disabled={level >= ZOOM_MAX}
            onClick={() => onZoom?.(1)}
            className="border border-hud-line px-1.5 hover:text-hud-ice disabled:opacity-40"
          >
            +
          </button>
        </span>
      </header>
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
      {focusedTeam && (
        <TeamGraph
          key={focusedTeam.id}
          team={focusedTeam}
          cards={cards}
          onOpenSession={onOpenSession}
          keys={keys ?? ownKeys}
        />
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
              cards={cards}
              detail={level >= 1 && team.id === focused}
              onFocus={() => setFocus(team.id)}
              onOpenSession={onOpenSession}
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
  cards,
  detail,
  onFocus,
  onOpenSession,
  onRole,
  onStop,
}: {
  team: Team;
  models: Models;
  cards: ReadonlyMap<string, SessionCard>;
  detail: boolean;
  onFocus: () => void;
  onOpenSession?: (sessionId: string) => void;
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
        <button
          type="button"
          aria-label={`focus team ${team.id}`}
          aria-pressed={detail}
          onClick={onFocus}
          className="truncate text-left text-hud-ice hover:text-hud-cyan"
        >
          {team.goal}
        </button>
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
      {team.detail && <p className="text-xs text-hud-gold">{team.detail}</p>}
      {detail ? (
        <>
          <p className="text-xs text-hud-dim">
            {team.profile} profile · {team.reason}
          </p>
          <ol aria-label="stages" className="mt-2 flex flex-col gap-1">
            {STAGE_ROLES.map((role) => (
              <RoleRows
                key={role}
                role={role}
                team={team}
                models={models}
                cards={cards}
                locked={ended}
                onOpenSession={onOpenSession}
                onRole={onRole}
              />
            ))}
          </ol>
        </>
      ) : (
        <ol aria-label="pipeline" className="mt-1 flex flex-wrap items-center gap-1 text-xs">
          {STAGE_ROLES.map((role) => {
            const stages = team.stages.filter((s) => s.role === role);
            const line = team.roles.find((l) => l.role === role);
            return (
              <li key={role} className="flex items-center gap-1 text-hud-dim">
                <span className="font-hud text-[10px] tracking-[0.15em] text-hud-cyan uppercase">
                  {role}
                </span>
                {stages.length > 0
                  ? stages.map((s, i) => (
                      // A role can have several stages (reviewers run side by side).
                      // biome-ignore lint/suspicious/noArrayIndexKey: stages have no id
                      <span key={i} className="text-hud-ice">
                        {s.state}
                      </span>
                    ))
                  : (line?.agent ?? "no candidate")}
              </li>
            );
          })}
        </ol>
      )}
    </li>
  );
}

function RoleRows({
  role,
  team,
  models,
  cards,
  locked,
  onOpenSession,
  onRole,
}: {
  role: StageRole;
  team: Team;
  models: Models;
  cards: ReadonlyMap<string, SessionCard>;
  locked: boolean;
  onOpenSession?: (sessionId: string) => void;
  onRole: (role: StageRole, agent: string | null, model: string | null) => void;
}) {
  const line = team.roles.find((l) => l.role === role);
  const stages = team.stages.filter((s) => s.role === role);
  if (stages.length > 0) {
    return (
      <>
        {stages.map((stage, i) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: stages have no id
          <StageRow key={i} stage={stage} line={line} cards={cards} onOpenSession={onOpenSession} />
        ))}
      </>
    );
  }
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

function StageRow({
  stage,
  line,
  cards,
  onOpenSession,
}: {
  stage: Stage;
  line: Team["roles"][number] | undefined;
  cards: ReadonlyMap<string, SessionCard>;
  onOpenSession?: (sessionId: string) => void;
}) {
  const card = stage.sessionId ? cards.get(stage.sessionId) : undefined;
  return (
    <li className="flex flex-wrap items-center gap-2 text-xs">
      <span className="w-16 font-hud text-[10px] tracking-[0.15em] text-hud-cyan uppercase">
        {stage.role}
      </span>
      <span className="text-hud-ice">
        {stage.agent}
        {stage.model ? ` · ${stage.model}` : ""}
      </span>
      {line && <span className="text-hud-dim">({line.source})</span>}
      <span className="text-hud-dim">stage {stage.state}</span>
      {card?.step && <span className="truncate text-sky-300">{card.step}</span>}
      {card && (
        <span className="text-hud-dim">
          {tokens(card.tokens.input)} in · {tokens(card.tokens.output)} out
        </span>
      )}
      {card && card.pendingApprovals > 0 && (
        <span className="text-hud-gold">{card.pendingApprovals} approvals</span>
      )}
      {stage.sessionId && onOpenSession && (
        <button
          type="button"
          onClick={() => onOpenSession(stage.sessionId as string)}
          className="ml-auto text-hud-cyan hover:underline"
        >
          Open {stage.role} session
        </button>
      )}
    </li>
  );
}
