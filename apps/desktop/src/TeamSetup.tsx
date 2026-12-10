import { useEffect, useState } from "react";
import { ADAPTERS, type AdapterId, type LauncherApi, type Models } from "./launcher.ts";
import { ModelSelect } from "./ModelSelect.tsx";
import {
  type RoleChoice,
  type RoutedPlan,
  STAGE_AGENTS,
  TEAM_ROLES,
  type TeamRole,
  type TeamsApi,
} from "./teams.ts";

const field = "rounded border border-neutral-700 bg-neutral-900 px-2 py-1 text-sm text-neutral-100";

/** The folder a new team works in, typed or chosen with the system picker. */
export function TeamFolder({
  dir,
  onDir,
  pickFolder,
  onError,
}: {
  dir: string;
  onDir: (dir: string) => void;
  pickFolder?: LauncherApi["pickFolder"];
  onError: (message: string) => void;
}) {
  const [browsing, setBrowsing] = useState(false);
  const browse = async () => {
    if (!pickFolder || browsing) return;
    setBrowsing(true);
    try {
      const picked = await pickFolder(dir);
      if (picked) onDir(picked);
    } catch (e) {
      onError(`Could not open the folder picker: ${String(e)}`);
    } finally {
      setBrowsing(false);
    }
  };
  return (
    <div className="flex items-center gap-2 text-xs text-hud-dim">
      <label htmlFor="team-dir">Folder</label>
      <input
        id="team-dir"
        value={dir}
        placeholder="/path/to/project"
        onChange={(e) => onDir(e.target.value)}
        className={`${field} min-w-0 flex-1`}
      />
      {pickFolder && (
        <button
          type="button"
          disabled={browsing}
          onClick={() => void browse()}
          className="shrink-0 border border-hud-line px-2 py-1 text-hud-ice hover:bg-neutral-800 disabled:opacity-40"
        >
          {browsing ? "Choosing…" : "Browse…"}
        </button>
      )}
    </div>
  );
}

/**
 * Who takes each role of a new team. Every role starts on its routed agent; choosing one here
 * holds for the whole team. The orchestrator still decides which of the roles a goal needs.
 */
export function TeamRoles({
  api,
  models,
  choices,
  onChoices,
}: {
  api: Pick<TeamsApi, "plan">;
  models: Models;
  choices: RoleChoice[];
  onChoices: (choices: RoleChoice[]) => void;
}) {
  const [open, setOpen] = useState(false);
  const [routed, setRouted] = useState<RoutedPlan>({});
  useEffect(() => {
    if (!open) return;
    let gone = false;
    api
      .plan()
      .then((p) => !gone && setRouted(p))
      .catch(() => undefined); // "default" is still a choice without knowing what it is
    return () => {
      gone = true;
    };
  }, [api, open]);
  const set = (role: TeamRole, choice: Omit<RoleChoice, "role"> | null) =>
    onChoices(
      TEAM_ROLES.flatMap((r) => {
        if (r !== role) return choices.filter((c) => c.role === r);
        return choice ? [{ role, ...choice }] : [];
      }),
    );
  return (
    <div className="flex flex-col gap-1 text-xs text-hud-dim">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className="self-start text-hud-cyan hover:underline"
      >
        Agents and models
        {choices.length > 0 ? ` (${choices.length} chosen)` : ""}
      </button>
      {open && (
        <fieldset
          aria-label="team roles"
          className="flex flex-col gap-2 border border-hud-line p-2"
        >
          {TEAM_ROLES.map((role) => {
            const chosen = choices.find((c) => c.role === role);
            const pick = routed[role];
            const adapter = ADAPTERS.find((a) => a.id === chosen?.agent);
            return (
              <div key={role} className="flex flex-wrap items-end gap-2">
                <label className="flex flex-col gap-1">
                  {role}
                  <select
                    aria-label={`${role} agent`}
                    className={field}
                    value={chosen?.agent ?? ""}
                    onChange={(e) => {
                      const agent = STAGE_AGENTS.find((a) => a === e.target.value);
                      set(role, agent ? { agent, model: null } : null);
                    }}
                  >
                    <option value="">
                      {pick
                        ? `Default: ${pick.agent}${pick.model ? ` · ${pick.model}` : ""}`
                        : "Default"}
                    </option>
                    {STAGE_AGENTS.map((a) => (
                      <option key={a} value={a}>
                        {a}
                      </option>
                    ))}
                  </select>
                </label>
                {chosen && adapter?.takesModel && (
                  <ModelSelect
                    key={chosen.agent}
                    label={`${role} model`}
                    choices={models[chosen.agent as AdapterId]}
                    value={chosen.model ?? ""}
                    onChange={(model) =>
                      set(role, { agent: chosen.agent, model: model.trim() || null })
                    }
                  />
                )}
              </div>
            );
          })}
          {choices.length > 0 && (
            <button
              type="button"
              onClick={() => onChoices([])}
              className="self-start hover:text-hud-ice"
            >
              Use the defaults
            </button>
          )}
        </fieldset>
      )}
    </div>
  );
}
