import type { SessionCard } from "@rook/protocol";
import { type FormEvent, type MutableRefObject, useEffect, useRef, useState } from "react";
import { type BoardStore, useBoard } from "./board.ts";
import { ChangesView } from "./ChangesView.tsx";
import { type Controls, tauriControls } from "./controls.ts";
import { tokens } from "./format.ts";
import { clampZoom, ZOOM_MAX, ZOOM_MIN } from "./interaction.ts";
import {
  type AdapterId,
  type LauncherApi,
  loadDir,
  type Models,
  NO_MODELS,
  saveDir,
  tauriLauncher,
} from "./launcher.ts";
import type { MainKeyHandler } from "./mainFocus.ts";
import { PromptImageChips } from "./PromptImageChips.tsx";
import { composePrompt, saveImages, usePromptImages } from "./promptImages.ts";
import { ReplyBox } from "./ReplyBox.tsx";
import { SessionStats } from "./SessionDetail.tsx";
import { TeamChat } from "./TeamChat.tsx";
import { TeamGraph } from "./TeamGraph.tsx";
import { TeamFolder, TeamRoles } from "./TeamSetup.tsx";
import { TerminalView } from "./TerminalView.tsx";
import { Timeline } from "./Timeline.tsx";
import { stepsLeft } from "./teamChat.ts";
import {
  type GraphNode,
  loadChoices,
  type RoleChoice,
  type RoleLine,
  STAGE_AGENTS,
  STAGE_ROLES,
  type Stage,
  type StageRole,
  saveChoices,
  type Team,
  type TeamsApi,
  tauriTeams,
} from "./teams.ts";
import type { FetchPage } from "./timeline.ts";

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
  store,
  timelineFetcher,
  controls,
  cards = NO_CARDS,
  zoom = ZOOM_MIN,
  onZoom,
  onOpenSession,
  keys,
  save = saveImages,
  onTeams,
  show,
}: {
  /** The current project: the folder a new team starts in unless another is chosen. */
  cwd: string;
  api?: TeamsApi;
  launcher?: Pick<LauncherApi, "models" | "pickFolder">;
  every?: number;
  /** The live board, to show each stage's session next to it. */
  store?: BoardStore;
  timelineFetcher?: FetchPage;
  controls?: Controls;
  cards?: ReadonlyMap<string, SessionCard>;
  /** 0 is one row per team; 1 opens the focused team in place. */
  zoom?: number;
  onZoom?: (by: 1 | -1) => void;
  /** Open a stage's session. The canvas stays on screen. */
  onOpenSession?: (sessionId: string) => void;
  /** Where the main region's keys go while the team graph is on screen. */
  keys?: MutableRefObject<MainKeyHandler | null>;
  /** Writes pasted images to a folder and returns their paths (the goal names them). */
  save?: typeof saveImages;
  /** Told the teams each time the list is read or changes, so the board can list them. */
  onTeams?: (teams: Team[]) => void;
  /** A team to focus (the board's row for it was chosen); `n` makes a repeated choice count. */
  show?: { id: string; n: number } | null;
}) {
  const ownKeys = useRef<MainKeyHandler | null>(null);
  const [teams, setTeams] = useState<Team[]>([]);
  const [models, setModels] = useState<Models>(NO_MODELS);
  const [goal, setGoal] = useState("");
  // The folder follows the current project until a person types or picks one.
  const [chosenDir, setChosenDir] = useState<string | null>(null);
  const dir = chosenDir ?? (cwd || loadDir());
  const folder = dir.trim();
  const [choices, setChoices] = useState<RoleChoice[]>(() => loadChoices());
  const pics = usePromptImages();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [selection, setSelection] = useState<{ teamId: string; node: NodeKey } | null>(null);
  const level = clampZoom(zoom);
  useEffect(() => {
    onTeams?.(teams);
  }, [teams, onTeams]);
  useEffect(() => {
    if (show) {
      setFocus(show.id);
      setSelection(null);
    }
  }, [show]);
  const focused = teams.find((t) => t.id === focus)?.id ?? teams[0]?.id ?? null;
  const focusedTeam = teams.find((t) => t.id === focused);

  // A box of the graph selects its stage, so the flow and the process pane show it. The
  // orchestrator has no stage in the flow, so its session opens on the board instead.
  const openNode = (team: Team, node: GraphNode) => {
    if (!node.sessionId) return;
    if (node.role === "orchestrator") {
      onOpenSession?.(node.sessionId);
      return;
    }
    const index = team.stages
      .filter((s) => s.role === node.role)
      .findIndex((s) => s.sessionId === node.sessionId);
    if (index < 0) return;
    setFocus(team.id);
    setSelection({ teamId: team.id, node: nodeKey(node.role, index) });
    if (level < 1) onZoom?.(1);
  };

  const selectedTeam =
    level >= 1 && selection?.teamId === focused ? teams.find((t) => t.id === focused) : undefined;
  const stage = selectedTeam && selection ? stageOf(selectedTeam, selection.node) : undefined;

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

  const empty = goal.trim() === "" && pics.images.length === 0;
  const start = async (e: FormEvent) => {
    e.preventDefault();
    if (busy || empty || folder === "") return;
    setBusy(true);
    setError(null);
    try {
      // Images are files in the project's ignored attachments folder; the goal names them.
      const paths = pics.images.length > 0 ? await save(folder, pics.images) : [];
      const team = await api.start(composePrompt(goal.trim(), paths), folder, choices);
      saveDir(folder);
      saveChoices(choices);
      setTeams((cur) => [team, ...cur]);
      setFocus(team.id);
      setSelection(null);
      setGoal("");
      pics.clear();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 lg:flex-row">
      <section aria-label="teams" className="flex min-w-0 flex-1 flex-col gap-3 p-4">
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
        <form
          aria-label="start team"
          onSubmit={(e) => void start(e)}
          onPaste={folder ? pics.onPaste : undefined}
          onDragOver={folder ? pics.onDragOver : undefined}
          onDrop={folder ? pics.onDrop : undefined}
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
          <TeamFolder
            dir={dir}
            onDir={setChosenDir}
            pickFolder={launcher.pickFolder}
            onError={setError}
          />
          <TeamRoles api={api} models={models} choices={choices} onChoices={setChoices} />
          {folder !== "" && (
            <PromptImageChips
              images={pics.images}
              error={pics.error}
              disabled={busy}
              onAdd={(f) => void pics.add(f)}
              onRemove={pics.remove}
            />
          )}
          <div className="flex items-center gap-2 text-xs text-hud-dim">
            <button
              type="submit"
              disabled={busy || empty || folder === ""}
              className="border border-hud-cyan/60 px-2 py-0.5 text-hud-cyan hover:bg-hud-cyan/10 disabled:opacity-40"
            >
              Start team
            </button>
            <span>
              {folder === ""
                ? "Choose a project directory first."
                : `Works in ${folder} on its own branch.`}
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
            onOpen={(node) => openNode(focusedTeam, node)}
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
                onFocus={() => {
                  if (focused !== team.id) setSelection(null);
                  setFocus(team.id);
                }}
                node={selection?.teamId === team.id ? selection.node : null}
                onNode={(node) => setSelection({ teamId: team.id, node })}
                onOpenSession={onOpenSession}
                onRole={(role, agent, model) =>
                  void act(() => api.setRole(team.id, role, agent, model))
                }
                onStop={() => void act(() => api.stop(team.id))}
              />
            ))}
          </ul>
        )}
        {selectedTeam && selection && (
          <StageDetails
            key={selectedTeam.id + selection.node}
            team={selectedTeam}
            focus={selection.node}
            stage={stage}
            store={store}
            fetcher={timelineFetcher}
          />
        )}
      </section>
      {focusedTeam && (
        <aside
          aria-label="team conversation"
          className="flex min-h-80 w-full min-w-0 flex-col gap-2 border-l border-hud-line p-4 lg:w-96"
        >
          <h3 className="font-hud text-[11px] tracking-[0.2em] text-hud-cyan uppercase">
            Team conversation
          </h3>
          <TeamChat key={focusedTeam.id} team={focusedTeam} fetcher={timelineFetcher} />
          {store &&
            focusedTeam.stages.map((s) =>
              s.state === "running" && s.sessionId ? (
                <StageReply
                  key={s.sessionId}
                  store={store}
                  id={s.sessionId}
                  role={s.role}
                  controls={controls}
                  worktree={focusedTeam.worktree}
                />
              ) : null,
            )}
          <TeamMessage
            key={`message-${focusedTeam.id}`}
            team={focusedTeam}
            save={save}
            onSend={async (text) => {
              setError(null);
              try {
                replace(await api.followUp(focusedTeam.id, text));
                return true;
              } catch (e) {
                setError(String(e));
                return false;
              }
            }}
          />
        </aside>
      )}
    </div>
  );
}

function TeamCard({
  team,
  models,
  cards,
  detail,
  node,
  onNode,
  onFocus,
  onOpenSession,
  onRole,
  onStop,
}: {
  team: Team;
  models: Models;
  cards: ReadonlyMap<string, SessionCard>;
  detail: boolean;
  node: NodeKey | null;
  onNode: (key: NodeKey) => void;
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
          <ol aria-label="stages" className="mt-2 flex flex-col items-stretch gap-1">
            {STAGE_ROLES.map((role, n) => {
              const lines = team.roles.filter((l) => l.role === role);
              const stages = team.stages.filter((s) => s.role === role);
              const count = Math.max(lines.length, stages.length, 1);
              const locked = ended || stages.length > 0;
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
                        selected={node === nodeKey(role, i)}
                        onFocus={() => onNode(nodeKey(role, i))}
                        card={stages[i]?.sessionId ? cards.get(stages[i].sessionId) : undefined}
                        onOpenSession={onOpenSession}
                        onRole={onRole}
                      />
                    ))}
                  </div>
                </li>
              );
            })}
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

/**
 * The conversation with a team: a person can send a message at any time. A team that has ended
 * starts a new round on it; a working team holds it until its next step, when the orchestrator
 * plans again and may keep, change or drop what is left.
 */
function TeamMessage({
  team,
  onSend,
  save,
}: {
  team: Team;
  /** Sends the message; true when the daemon took it. */
  onSend: (text: string) => Promise<boolean>;
  save: typeof saveImages;
}) {
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const pics = usePromptImages();
  const ended = ENDED.has(team.status);
  // Images are saved in the team's worktree, where its agents work.
  const canAttach = team.worktree !== "";
  const empty = text.trim() === "" && pics.images.length === 0;
  const send = async (e?: FormEvent) => {
    e?.preventDefault();
    if (sending || empty) return;
    setSending(true);
    setProblem(null);
    try {
      const paths = pics.images.length > 0 ? await save(team.worktree, pics.images) : [];
      if (await onSend(composePrompt(text.trim(), paths))) {
        setText("");
        pics.clear();
      }
    } catch (err) {
      setProblem(String(err));
    } finally {
      setSending(false);
    }
  };
  return (
    <form
      aria-label={`message team ${team.id}`}
      onSubmit={(e) => void send(e)}
      onPaste={canAttach ? pics.onPaste : undefined}
      onDragOver={canAttach ? pics.onDragOver : undefined}
      onDrop={canAttach ? pics.onDrop : undefined}
      className="flex flex-col gap-1"
    >
      {team.queued.length > 0 && (
        <section aria-label="queued messages" className="text-xs text-hud-dim">
          <p>Waiting for the orchestrator, before the next step:</p>
          <ol className="list-inside list-decimal text-hud-ice">
            {team.queued.map((m, i) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: messages may repeat and have no id
              <li key={i} className="truncate">
                {m}
              </li>
            ))}
          </ol>
        </section>
      )}
      <textarea
        aria-label="message to team"
        value={text}
        rows={2}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) void send();
        }}
        placeholder={
          ended
            ? "Give this team another goal…"
            : "Message the orchestrator: redirect or add a task…"
        }
        className="resize-none border border-hud-line bg-hud-panel px-2 py-1 text-sm text-hud-ice"
      />
      {canAttach && (
        <PromptImageChips
          images={pics.images}
          error={pics.error}
          disabled={sending}
          onAdd={(f) => void pics.add(f)}
          onRemove={pics.remove}
        />
      )}
      <div className="flex items-center gap-2 text-xs text-hud-dim">
        <button
          type="submit"
          disabled={sending || empty}
          className="border border-hud-cyan/60 px-2 py-0.5 text-hud-cyan hover:bg-hud-cyan/10 disabled:opacity-40"
        >
          Send to team
        </button>
        <span>{hint(team, ended)}</span>
      </div>
      {problem && (
        <p role="alert" className="text-xs text-hud-red">
          {problem}
        </p>
      )}
    </form>
  );
}

/** What sending a message does now, in the words of what is left of the round. */
function hint(team: Team, ended: boolean): string {
  if (ended) return "Starts a new round in the same worktree.";
  const later = stepsLeft(team)
    .map((s) => s.role)
    .filter((r) => r === "tester" || r === "reviewer");
  const before =
    later.length > 0
      ? ` More work goes to a coder before the ${later.join(" and the ")}, so they run once.`
      : "";
  return `The work continues: the orchestrator adds this to the plan before the next step.${before} Stop the team first to redirect it now.`;
}

/** A node of the flow: a role and which line of it (reviewers can run side by side). */
type NodeKey = `${StageRole}:${number}`;

const nodeKey = (role: StageRole, index: number): NodeKey => `${role}:${index}`;

function stageOf(team: Team, key: NodeKey): Stage | undefined {
  const [role, index] = key.split(":");
  return team.stages.filter((s) => s.role === role)[Number(index)];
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
  card,
  onOpenSession,
  onFocus,
  onRole,
}: {
  role: StageRole;
  line: RoleLine | undefined;
  stage: Stage | undefined;
  models: Models;
  locked: boolean;
  selected: boolean;
  card?: SessionCard;
  onOpenSession?: (sessionId: string) => void;
  onFocus: () => void;
  onRole: (role: StageRole, agent: string | null, model: string | null) => void;
}) {
  const agent = stage?.agent ?? line?.agent ?? null;
  const model = stage ? stage.model : (line?.model ?? null);
  const sessionId = stage?.sessionId;
  const choices: AdapterId[] = [...STAGE_AGENTS];
  return (
    <fieldset
      aria-label={`${role} node`}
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
      {line && <span className="text-hud-dim">({line.source})</span>}
      {card?.step && <span className="truncate text-sky-300">{card.step}</span>}
      {card && (
        <span className="text-hud-dim">
          {tokens(card.tokens.input)} in · {tokens(card.tokens.output)} out
        </span>
      )}
      {card && card.pendingApprovals > 0 && (
        <span className="text-hud-gold">{card.pendingApprovals} approvals</span>
      )}
      {sessionId && onOpenSession && (
        <button
          type="button"
          onClick={() => onOpenSession(sessionId)}
          className="ml-auto text-hud-cyan hover:underline"
        >
          Open {role} session
        </button>
      )}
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
    </fieldset>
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

/** A reply to a stage that waits for one, under the team's conversation. */
function StageReply({
  store,
  id,
  role,
  controls,
  worktree,
}: {
  store: BoardStore;
  id: string;
  role: string;
  controls?: Controls;
  worktree: string;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  const waiting =
    card?.state === "waiting_input" &&
    (card.agent === "claude" || card.agent === "codex" || card.agent === "grok") &&
    !card.parentId;
  return waiting ? (
    <section aria-label={`reply to the ${role}`} className="flex flex-col gap-1">
      <p className="text-xs text-hud-gold">The {role} is waiting for your reply.</p>
      <ReplyBox
        onSend={(text) => (controls ?? tauriControls).reply(id, text)}
        cwd={worktree || undefined}
      />
    </section>
  ) : null;
}
