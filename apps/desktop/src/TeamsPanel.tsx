import { type FormEvent, useEffect, useState } from "react";
import { type BoardStore, useBoard } from "./board.ts";
import { ChangesView } from "./ChangesView.tsx";
import { type Controls, tauriControls } from "./controls.ts";
import {
  type AdapterId,
  type LauncherApi,
  type Models,
  NO_MODELS,
  tauriLauncher,
} from "./launcher.ts";
import { ReplyBox } from "./ReplyBox.tsx";
import { SessionStats } from "./SessionDetail.tsx";
import { TerminalView } from "./TerminalView.tsx";
import { Timeline } from "./Timeline.tsx";
import {
  type RoleLine,
  STAGE_AGENTS,
  STAGE_ROLES,
  type Stage,
  type StageRole,
  type Team,
  type TeamsApi,
  tauriTeams,
} from "./teams.ts";
import type { FetchPage } from "./timeline.ts";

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
  store,
  timelineFetcher,
  controls,
}: {
  /** The project a new team works in (a git repository). */
  cwd: string;
  api?: TeamsApi;
  launcher?: Pick<LauncherApi, "models">;
  every?: number;
  /** The board, for a stage's session (its state, cost and reply box). Without it, only the diagram. */
  store?: BoardStore;
  timelineFetcher?: FetchPage;
  controls?: Controls;
}) {
  const [teams, setTeams] = useState<Team[]>([]);
  const [models, setModels] = useState<Models>(NO_MODELS);
  const [goal, setGoal] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [teamId, setTeamId] = useState<string | null>(null);
  const [focus, setFocus] = useState<NodeKey | null>(null);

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

  const team = teams.find((t) => t.id === teamId) ?? teams[0];
  const stage = team && focus ? stageOf(team, focus) : undefined;
  const sessionId = stage?.sessionId ?? null;

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 lg:flex-row">
      <section aria-label="teams" className="flex min-w-0 flex-1 flex-col gap-3 p-4">
        <h2 className="font-hud text-[11px] tracking-[0.2em] text-hud-cyan">TEAMS</h2>
        <form
          aria-label="start team"
          onSubmit={(e) => void start(e)}
          className="flex flex-col gap-1"
        >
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
          <>
            <ul aria-label="team list" className="flex flex-col gap-1">
              {teams.map((t) => (
                <li key={t.id} aria-label={`team ${t.id}`}>
                  <button
                    type="button"
                    aria-pressed={t.id === team?.id}
                    onClick={() => {
                      setTeamId(t.id);
                      setFocus(null);
                    }}
                    className={`flex w-full items-center gap-2 border px-2 py-1 text-left text-sm ${t.id === team?.id ? "border-hud-cyan/60 bg-hud-cyan/5" : "border-hud-line bg-hud-panel/60"}`}
                  >
                    <span className="font-hud text-[10px] tracking-[0.15em] text-hud-gold uppercase">
                      {t.status}
                    </span>
                    <span className="truncate text-hud-ice">{t.goal}</span>
                  </button>
                </li>
              ))}
            </ul>
            {team && (
              <TeamFlow
                team={team}
                models={models}
                focus={focus}
                onFocus={setFocus}
                onRole={(role, agent, model) =>
                  void act(() => api.setRole(team.id, role, agent, model))
                }
                onStop={() => void act(() => api.stop(team.id))}
              />
            )}
            {team && focus && (
              <StageDetails
                key={`${team.id}:${focus}`}
                team={team}
                focus={focus}
                stage={stage}
                store={store}
                fetcher={timelineFetcher}
              />
            )}
          </>
        )}
      </section>
      {team && focus && (
        <StageChat
          key={`${team.id}:${focus}:chat`}
          focus={focus}
          stage={stage}
          sessionId={sessionId}
          store={store}
          fetcher={timelineFetcher}
          controls={controls}
        />
      )}
    </div>
  );
}

/** A node of the flow: a role and which line of it (reviewers can run side by side). */
type NodeKey = `${StageRole}:${number}`;

const nodeKey = (role: StageRole, index: number): NodeKey => `${role}:${index}`;

function stageOf(team: Team, key: NodeKey): Stage | undefined {
  const [role, index] = key.split(":");
  return team.stages.filter((s) => s.role === role)[Number(index)];
}

function TeamFlow({
  team,
  models,
  focus,
  onFocus,
  onRole,
  onStop,
}: {
  team: Team;
  models: Models;
  focus: NodeKey | null;
  onFocus: (key: NodeKey) => void;
  onRole: (role: StageRole, agent: string | null, model: string | null) => void;
  onStop: () => void;
}) {
  const over = ENDED.has(team.status);
  return (
    <fieldset aria-label={`flow ${team.id}`} className="border border-hud-line bg-hud-panel/60 p-2">
      <header className="flex items-center gap-2 text-sm">
        <span className="font-hud text-[10px] tracking-[0.15em] text-hud-gold uppercase">
          {team.status}
        </span>
        <span className="truncate text-hud-ice">{team.goal}</span>
        {!over && (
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
      <ol aria-label="stages" className="mt-2 flex flex-col items-stretch gap-1">
        {STAGE_ROLES.map((role, n) => {
          const lines = team.roles.filter((l) => l.role === role);
          const stages = team.stages.filter((s) => s.role === role);
          const count = Math.max(lines.length, stages.length, 1);
          const locked = over || stages.length > 0;
          return (
            <li key={role} className="flex flex-col items-center gap-1">
              {n > 0 && (
                <span aria-hidden="true" className="text-hud-dim">
                  ↓
                </span>
              )}
              <div className="flex w-full flex-wrap justify-center gap-2">
                {Array.from({ length: count }, (_, i) => (
                  <FlowNode
                    key={nodeKey(role, i)}
                    role={role}
                    line={lines[i]}
                    stage={stages[i]}
                    models={models}
                    locked={locked}
                    selected={focus === nodeKey(role, i)}
                    onFocus={() => onFocus(nodeKey(role, i))}
                    onRole={onRole}
                  />
                ))}
              </div>
            </li>
          );
        })}
      </ol>
    </fieldset>
  );
}

const STATE_TEXT: Record<string, string> = {
  running: "text-hud-cyan",
  done: "text-hud-green",
  failed: "text-hud-red",
  stopped: "text-hud-gold",
};

function FlowNode({
  role,
  line,
  stage,
  models,
  locked,
  selected,
  onFocus,
  onRole,
}: {
  role: StageRole;
  line: RoleLine | undefined;
  stage: Stage | undefined;
  models: Models;
  locked: boolean;
  selected: boolean;
  onFocus: () => void;
  onRole: (role: StageRole, agent: string | null, model: string | null) => void;
}) {
  const agent = stage?.agent ?? line?.agent ?? null;
  const model = stage ? stage.model : (line?.model ?? null);
  const choices: AdapterId[] = [...STAGE_AGENTS];
  return (
    <div
      className={`flex min-w-44 flex-col gap-1 border p-2 text-xs ${selected ? "border-hud-cyan bg-hud-cyan/10" : "border-hud-line"}`}
    >
      <button
        type="button"
        aria-label={`${role} stage`}
        aria-pressed={selected}
        onClick={onFocus}
        className="flex flex-col items-start gap-0.5 text-left"
      >
        <span className="font-hud text-[10px] tracking-[0.15em] text-hud-cyan uppercase">
          {role}
        </span>
        <span className="text-hud-ice">
          {agent ?? "no candidate"}
          {model ? ` · ${model}` : ""}
        </span>
        {stage ? (
          <span className={STATE_TEXT[stage.state]}>stage {stage.state}</span>
        ) : (
          <span className="text-hud-dim">not started</span>
        )}
      </button>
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
    </div>
  );
}

type DetailTab = "activity" | "terminal" | "changes";

/** The main view of one stage: why it is where it is, its stats, its actions, terminal and changes. */
function StageDetails({
  team,
  focus,
  stage,
  store,
  fetcher,
}: {
  team: Team;
  focus: NodeKey;
  stage: Stage | undefined;
  store?: BoardStore;
  fetcher?: FetchPage;
}) {
  const [tab, setTab] = useState<DetailTab>("activity");
  const role = focus.split(":")[0] as StageRole;
  const line = team.roles.filter((l) => l.role === role)[Number(focus.split(":")[1])];
  const id = stage?.sessionId ?? null;
  return (
    <section
      aria-label={`${role} details`}
      className="flex min-h-0 flex-col gap-2 border-t border-hud-line pt-2"
    >
      <h3 className="font-hud text-[11px] tracking-[0.2em] text-hud-cyan uppercase">{role}</h3>
      {!stage ? (
        <p className="text-xs text-hud-dim">
          This stage has not started.
          {line?.reason ? ` ${line.reason}` : ""}
        </p>
      ) : (
        <>
          {stage.detail && <p className="text-xs text-hud-gold">{stage.detail}</p>}
          {id === null ? (
            <p className="text-xs text-hud-dim">This stage has no session.</p>
          ) : (
            <>
              {store && <StageStats store={store} id={id} />}
              <nav className="flex gap-1">
                {(["activity", "terminal", "changes"] as const).map((t) => (
                  <button
                    key={t}
                    type="button"
                    aria-pressed={tab === t}
                    onClick={() => setTab(t)}
                    className={`px-2 py-0.5 font-hud text-[10px] uppercase tracking-[0.2em] ${tab === t ? "border-b border-hud-cyan text-hud-cyan" : "text-hud-dim hover:text-hud-ice"}`}
                  >
                    {t}
                  </button>
                ))}
              </nav>
              <div className="h-80 min-h-0">
                {tab === "activity" ? (
                  <Timeline
                    sessionId={id}
                    live={stage.state === "running"}
                    fetcher={fetcher}
                    speakers={["action", "system"]}
                  />
                ) : tab === "changes" ? (
                  <ChangesView sessionId={id} version={stage.state} />
                ) : (
                  <TerminalView sessionId={id} />
                )}
              </div>
            </>
          )}
        </>
      )}
    </section>
  );
}

function StageStats({ store, id }: { store: BoardStore; id: string }) {
  const card = useBoard(store, (s) => s.cards.get(id));
  return card ? <SessionStats card={card} /> : null;
}

/** The side panel: the stage's conversation (you and the agent), and a reply while it waits. */
function StageChat({
  focus,
  stage,
  sessionId,
  store,
  fetcher,
  controls,
}: {
  focus: NodeKey;
  stage: Stage | undefined;
  sessionId: string | null;
  store?: BoardStore;
  fetcher?: FetchPage;
  controls?: Controls;
}) {
  const role = focus.split(":")[0];
  return (
    <aside
      aria-label={`${role} conversation`}
      className="flex min-h-80 w-full min-w-0 flex-col gap-2 border-l border-hud-line p-4 lg:w-96"
    >
      <h3 className="font-hud text-[11px] tracking-[0.2em] text-hud-cyan uppercase">
        {role} conversation
      </h3>
      {sessionId === null || !stage ? (
        <p className="text-xs text-hud-dim">No conversation yet.</p>
      ) : (
        <>
          <div className="min-h-0 flex-1">
            <Timeline
              sessionId={sessionId}
              live={stage.state === "running"}
              fetcher={fetcher}
              speakers={["you", "agent"]}
            />
          </div>
          {store && <StageReply store={store} id={sessionId} controls={controls} />}
        </>
      )}
    </aside>
  );
}

function StageReply({
  store,
  id,
  controls,
}: {
  store: BoardStore;
  id: string;
  controls?: Controls;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  const waiting =
    card?.state === "waiting_input" &&
    (card.agent === "claude" || card.agent === "codex" || card.agent === "grok") &&
    !card.parentId;
  return waiting ? (
    <ReplyBox onSend={(text) => (controls ?? tauriControls).reply(id, text)} />
  ) : null;
}
