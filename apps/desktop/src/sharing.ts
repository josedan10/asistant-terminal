import { invoke } from "@tauri-apps/api/core";

/** One selection waiting to go out with a conversation's next message. */
export interface SharedItem {
  source: string;
  chars: number;
}

/** Changing a conversation's model, and sharing text into it. */
export interface SharingApi {
  /** The model its next message runs with; `null` goes back to the agent's default. */
  setModel(id: string, model: string | null): Promise<void>;
  /** Queue text for the conversation's next message; resolves to how many items now wait. */
  share(id: string, source: string, text: string): Promise<number>;
  shared(id: string): Promise<SharedItem[]>;
  clearShared(id: string): Promise<void>;
  /** Turn assisted mode on or off: a shell of the person's own, and an agent that only reads. */
  setAssisted(id: string, assisted: boolean): Promise<void>;
  /** What a Codex conversation's next message may touch: nothing, or its own folder. */
  setSandbox(id: string, sandbox: Sandbox): Promise<void>;
}

/** Codex sandboxes the desktop offers; full access never is. */
export type Sandbox = "read-only" | "workspace-write";

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** `sessions.shared` reply -> items; malformed entries are dropped, never trusted. */
export function parseShared(raw: unknown): SharedItem[] {
  if (!isObj(raw) || !Array.isArray(raw.items)) return [];
  return raw.items.flatMap((i) =>
    isObj(i) && typeof i.source === "string" && typeof i.chars === "number"
      ? [{ source: i.source, chars: i.chars }]
      : [],
  );
}

export const tauriSharing: SharingApi = {
  async setModel(id, model) {
    await invoke("session_set_model", { sessionId: id, model });
  },
  async share(id, source, text) {
    const r = await invoke<{ pending?: unknown }>("session_share", { sessionId: id, source, text });
    return typeof r?.pending === "number" ? r.pending : 0;
  },
  async shared(id) {
    return parseShared(await invoke("session_shared", { sessionId: id }));
  },
  async clearShared(id) {
    await invoke("session_clear_shared", { sessionId: id });
  },
  async setAssisted(id, assisted) {
    await invoke("session_set_assisted", { sessionId: id, assisted });
  },
  async setSandbox(id, sandbox) {
    await invoke("session_set_sandbox", { sessionId: id, sandbox });
  },
};
