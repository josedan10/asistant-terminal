import { invoke } from "@tauri-apps/api/core";

export type Stage = "signed_out" | "needs_code" | "signed_in";

/** Shown once on a first sign-in so an authenticator app can be set up. */
export interface Enrollment {
  secret: string;
  uri: string;
}

export interface Step {
  stage: Stage;
  enrollment?: Enrollment;
}

export interface Device {
  id: string;
  name: string;
  createdAt?: string;
  lastSeen?: string;
  revokedAt?: string;
}

/** A one-time code for another computer. A secret until used or expired. */
export interface Pairing {
  code: string;
  expiresAt: string;
}

/** The (public) Supabase settings the sign-in needs. */
export interface AccountConfig {
  supabaseUrl: string;
  anonKey: string;
}

/**
 * The signed-in person lives in the Rust side's memory; the page only ever sees stages and results,
 * never a token.
 */
export interface AccountApi {
  stage(): Promise<Stage>;
  /** Opens the browser and resolves when it comes back; then the authenticator code is next. */
  signIn(config: AccountConfig): Promise<Step>;
  verify(code: string): Promise<Stage>;
  /**
   * Pick up the session the last launch kept in the keychain. Resolves signed out when there is
   * none (or it is no longer valid); rejects only when the server cannot be reached.
   */
  resume(config: AccountConfig): Promise<Stage>;
  /** Whether the next launch will pick this session up (the keychain accepted it). */
  remembered(): Promise<boolean>;
  signOut(): Promise<void>;
  devices(): Promise<Device[]>;
  revoke(deviceId: string): Promise<boolean>;
  createPairing(name: string): Promise<Pairing>;
  /** Pair this computer in one step; the code never reaches the page. */
  pairThisComputer(relayUrl: string, name: string): Promise<void>;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const STAGES = ["signed_out", "needs_code", "signed_in"];
const str = (v: unknown) => (typeof v === "string" ? v : undefined);

export function parseStage(raw: unknown): Stage {
  if (typeof raw !== "string" || !STAGES.includes(raw)) {
    throw new Error("unexpected sign-in state");
  }
  return raw as Stage;
}

export function parseStep(raw: unknown): Step {
  if (!isObj(raw)) throw new Error("unexpected sign-in state");
  const e = raw.enrollment;
  const enrollment =
    isObj(e) && typeof e.secret === "string" && typeof e.uri === "string"
      ? { secret: e.secret, uri: e.uri }
      : undefined;
  return { stage: parseStage(raw.stage), enrollment };
}

export function parseDevices(raw: unknown): Device[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((d): Device[] =>
    isObj(d) && typeof d.id === "string" && typeof d.name === "string"
      ? [
          {
            id: d.id,
            name: d.name,
            createdAt: str(d.createdAt),
            lastSeen: str(d.lastSeen),
            revokedAt: str(d.revokedAt),
          },
        ]
      : [],
  );
}

export function parsePairing(raw: unknown): Pairing {
  if (!isObj(raw) || typeof raw.code !== "string" || typeof raw.expiresAt !== "string") {
    throw new Error("unexpected pairing reply");
  }
  return { code: raw.code, expiresAt: raw.expiresAt };
}

/** The settings from the build's environment (`.env.local`), or null when they are not both set. */
export function configFromEnv(env: Record<string, unknown>): AccountConfig | null {
  const url = str(env.VITE_SUPABASE_URL)?.trim();
  const key = str(env.VITE_SUPABASE_ANON_KEY)?.trim();
  return url && key ? { supabaseUrl: url, anonKey: key } : null;
}

export const tauriAccount: AccountApi = {
  async stage() {
    return parseStage(await invoke("account_stage"));
  },
  async signIn(config) {
    return parseStep(
      await invoke("account_sign_in", {
        supabaseUrl: config.supabaseUrl,
        anonKey: config.anonKey,
      }),
    );
  },
  async verify(code) {
    return parseStage(await invoke("account_verify", { code }));
  },
  async resume(config) {
    return parseStage(
      await invoke("account_resume", {
        supabaseUrl: config.supabaseUrl,
        anonKey: config.anonKey,
      }),
    );
  },
  async remembered() {
    return (await invoke("account_remembered")) === true;
  },
  async signOut() {
    await invoke("account_sign_out");
  },
  async devices() {
    return parseDevices(await invoke("account_devices"));
  },
  async revoke(deviceId) {
    return (await invoke("account_revoke", { deviceId })) === true;
  },
  async createPairing(name) {
    return parsePairing(await invoke("account_create_pairing", { name }));
  },
  async pairThisComputer(relayUrl, name) {
    await invoke("account_pair_this_computer", { relayUrl, name });
  },
};
