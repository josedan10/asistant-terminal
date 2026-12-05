import { invoke } from "@tauri-apps/api/core";

/** What the user can do to a session from its detail view. */
export interface Controls {
  /** Ask the session to finish, or kill it at once with `force`. */
  stop(id: string, force: boolean): Promise<void>;
  /** Start an ended session again; resolves to the new session's id. */
  restart(id: string): Promise<string>;
  /** The next message of a conversation that is waiting for one. */
  reply(id: string, text: string): Promise<void>;
}

export const tauriControls: Controls = {
  async reply(id, text) {
    await invoke("session_reply", { sessionId: id, text });
  },
  async stop(id, force) {
    await invoke("session_stop", { sessionId: id, force });
  },
  async restart(id) {
    const r = await invoke<{ sessionId?: unknown }>("session_restart", { sessionId: id });
    if (typeof r?.sessionId !== "string") throw new Error("the daemon did not return a session id");
    return r.sessionId;
  },
};
