import { useEffect, useState } from "react";
import { type LauncherApi, type Models, NO_MODELS, tauriLauncher } from "./launcher.ts";
import { type Sandbox, type SharedItem, type SharingApi, tauriSharing } from "./sharing.ts";

/** Agents that take a model on their command line (Grok picks its own). */
type ModelAgent = "claude" | "codex";
const hasModelChoice = (agent: string): agent is ModelAgent =>
  agent === "claude" || agent === "codex";

/** What a conversation waiting for a message offers: its model, and the text shared into it. */
export function ConversationControls({
  id,
  agent,
  version,
  sharing = tauriSharing,
  launcher,
  assisted = false,
}: {
  id: string;
  agent: string;
  /** Changes whenever the shared list may have changed, so it is read again. */
  version: number | string;
  sharing?: SharingApi;
  launcher?: Pick<LauncherApi, "models">;
  /** Whether the session is in assisted mode now. */
  assisted?: boolean;
}) {
  return (
    <div className="flex flex-col gap-1">
      <AssistedToggle id={id} assisted={assisted} sharing={sharing} />
      {hasModelChoice(agent) && (
        <ModelPicker id={id} agent={agent} sharing={sharing} launcher={launcher} />
      )}
      {agent === "codex" && <SandboxPicker id={id} sharing={sharing} />}
      <SharedContext key={version} id={id} sharing={sharing} />
    </div>
  );
}

/**
 * Assisted mode for a conversation that is already running: the person gets a terminal of their
 * own in the session's folder, and the agent only reads, explains and suggests from its next turn.
 * It can only be turned on between turns, which is where this is shown.
 */
export function AssistedToggle({
  id,
  assisted,
  sharing = tauriSharing,
}: {
  id: string;
  assisted: boolean;
  sharing?: SharingApi;
}) {
  // What was just chosen, until the card catches up with it.
  const [chosen, setChosen] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the card changing is the reset
  useEffect(() => setChosen(null), [assisted]);
  const on = chosen ?? assisted;
  const toggle = async (next: boolean) => {
    setError(null);
    try {
      await sharing.setAssisted(id, next);
      setChosen(next);
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <div className="flex flex-wrap items-center gap-2 font-hud text-[10px] tracking-[0.15em] text-hud-dim">
      <label className="flex items-center gap-1">
        <input type="checkbox" checked={on} onChange={(e) => void toggle(e.target.checked)} />
        ASSISTED
      </label>
      <span className="text-hud-ice normal-case tracking-normal">
        {on
          ? "You work in the Terminal tab; the agent only reads, explains and suggests."
          : "Work in a terminal of your own while the agent only reads and suggests."}
      </span>
      {error && (
        <span role="alert" className="text-hud-red normal-case tracking-normal">
          {error}
        </span>
      )}
    </div>
  );
}

/**
 * The model the next message of a conversation runs with. "Agent default" leaves the choice to
 * the agent; any other choice is kept with the conversation (it survives a restart).
 */
export function ModelPicker({
  id,
  agent,
  sharing = tauriSharing,
  launcher = tauriLauncher,
}: {
  id: string;
  agent: ModelAgent;
  sharing?: SharingApi;
  launcher?: Pick<LauncherApi, "models">;
}) {
  const [models, setModels] = useState<Models>(NO_MODELS);
  const [value, setValue] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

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

  const options = models[agent];
  const choose = async (model: string) => {
    setError(null);
    try {
      await sharing.setModel(id, model || null);
      setValue(model);
      setNote(
        model ? `Next message runs on ${model}.` : "Next message runs on the agent's default.",
      );
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <div className="flex flex-wrap items-center gap-2 font-hud text-[10px] tracking-[0.15em] text-hud-dim">
      <label htmlFor={`model-${id}`}>MODEL</label>
      <select
        id={`model-${id}`}
        aria-label="model for the next message"
        value={value}
        onChange={(e) => void choose(e.target.value)}
        className="border border-hud-line bg-hud-panel px-1 py-0.5 text-xs text-hud-ice"
      >
        <option value="">Agent default</option>
        {options.map((m) => (
          <option key={m.id} value={m.id}>
            {m.label}
          </option>
        ))}
      </select>
      {note && <span className="text-hud-ice normal-case tracking-normal">{note}</span>}
      {error && (
        <span role="alert" className="text-hud-red normal-case tracking-normal">
          {error}
        </span>
      )}
    </div>
  );
}

/**
 * What a Codex conversation's next message may touch. A conversation started read-only (as every
 * Codex launch was before it could edit) can be let edit its folder from here, and back. The
 * choice is kept with the conversation; assisted mode still holds the agent to reading.
 */
export function SandboxPicker({
  id,
  sharing = tauriSharing,
}: {
  id: string;
  sharing?: SharingApi;
}) {
  const [value, setValue] = useState<Sandbox | "">("");
  const [error, setError] = useState<string | null>(null);
  const choose = async (next: Sandbox | "") => {
    if (next === "") return;
    setError(null);
    try {
      await sharing.setSandbox(id, next);
      setValue(next);
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <div className="flex flex-wrap items-center gap-2 font-hud text-[10px] tracking-[0.15em] text-hud-dim">
      <label htmlFor={`sandbox-${id}`}>FILES</label>
      <select
        id={`sandbox-${id}`}
        aria-label="what codex may touch"
        value={value}
        onChange={(e) => void choose(e.target.value as Sandbox | "")}
        className="border border-hud-line bg-hud-panel px-1 py-0.5 text-xs text-hud-ice"
      >
        <option value="">As it started</option>
        <option value="workspace-write">Can edit its folder</option>
        <option value="read-only">Read-only</option>
      </select>
      {value && (
        <span className="text-hud-ice normal-case tracking-normal">
          {value === "workspace-write"
            ? "Next message may edit files in this session's folder."
            : "Next message only reads."}
        </span>
      )}
      {error && (
        <span role="alert" className="text-hud-red normal-case tracking-normal">
          {error}
        </span>
      )}
    </div>
  );
}

/**
 * Selections shared into this conversation, which go out with its next message. It reads the list
 * when it mounts; the parent keys it by the card's last update, so it reads again after events.
 */
export function SharedContext({
  id,
  sharing = tauriSharing,
}: {
  id: string;
  sharing?: SharingApi;
}) {
  const [items, setItems] = useState<SharedItem[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let gone = false;
    sharing
      .shared(id)
      .then((list) => !gone && setItems(list))
      .catch(() => undefined);
    return () => {
      gone = true;
    };
  }, [id, sharing]);

  if (items.length === 0 && !error) return null;
  return (
    <div className="border border-hud-cyan/40 bg-hud-cyan/[0.05] px-2 py-1 text-xs text-hud-ice">
      <div className="flex items-center gap-2">
        <span className="font-hud text-[10px] tracking-[0.15em] text-hud-cyan">
          {items.length} SHARED {items.length === 1 ? "SELECTION" : "SELECTIONS"} WITH YOUR NEXT
          MESSAGE
        </span>
        <button
          type="button"
          onClick={() =>
            void sharing
              .clearShared(id)
              .then(() => setItems([]))
              .catch((e) => setError(String(e)))
          }
          className="ml-auto text-hud-dim hover:text-hud-ice"
        >
          Clear
        </button>
      </div>
      <ul className="mt-1 flex flex-col gap-0.5">
        {items.map((i, n) => (
          // The list is a replace-all snapshot that is only ever read in order, so the index is a
          // stable key for it.
          // biome-ignore lint/suspicious/noArrayIndexKey: see above
          <li key={n} className="truncate">
            {i.source} · {i.chars.toLocaleString()} characters
          </li>
        ))}
      </ul>
      {error && (
        <p role="alert" className="text-hud-red">
          {error}
        </p>
      )}
    </div>
  );
}
