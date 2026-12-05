/** @typedef {import("@rook/protocol").ServerMsg} ServerMsg */
/** @typedef {import("@rook/protocol").ClientMsg} ClientMsg */
/** @typedef {import("@rook/protocol").RemoteCommand} RemoteCommand */

export const SYNC_VERSION = 1;
const PING_MS = 20_000;
const COMMAND_TIMEOUT_MS = 30_000;

/**
 * What the relay said about a close, in words a person can act on.
 * @param {number} code
 */
export function closeReason(code) {
  switch (code) {
    case 4401:
      return "not signed in: the token is wrong or expired";
    case 4403:
      return "the token needs two-factor sign-in (aal2)";
    case 4426:
      return "this page is too old or too new for the relay; reload it";
    case 4429:
      return "too many connections or messages; wait a moment";
    case 4503:
      return "the relay's database is unavailable; try again";
    case 1000:
    case 1005:
      return "disconnected";
    default:
      return `disconnected (code ${code})`;
  }
}

/** A viewer connection to the relay. The token goes in the first frame, never in the URL. */
export class Viewer {
  /** @type {WebSocket} */
  #ws;
  /** @type {Map<string, { resolve: () => void, reject: (e: Error) => void, timer: ReturnType<typeof setTimeout> }>} */
  #pending = new Map();
  #next = 0;
  /** @type {ReturnType<typeof setInterval> | undefined} */
  #ping;

  /**
   * @param {object} o
   * @param {string} o.url
   * @param {string} o.token
   * @param {(m: ServerMsg) => void} o.onMessage
   * @param {(reason: string) => void} o.onClose
   * @param {typeof WebSocket} [o.WebSocketImpl]
   */
  constructor({ url, token, onMessage, onClose, WebSocketImpl = globalThis.WebSocket }) {
    this.#ws = new WebSocketImpl(url);
    let secret = token;
    this.#ws.addEventListener("open", () => {
      this.#send({ type: "hello", v: SYNC_VERSION, role: "viewer", token: secret });
      secret = ""; // not kept a moment longer than the first frame needs it
      this.#ping = setInterval(() => this.#send({ type: "ping" }), PING_MS);
    });
    this.#ws.addEventListener("message", (e) => {
      if (typeof e.data !== "string") return;
      let msg;
      try {
        msg = JSON.parse(e.data);
      } catch {
        return;
      }
      if (typeof msg !== "object" || msg === null || typeof msg.type !== "string") return;
      if (msg.type === "command_result") this.#settle(msg);
      onMessage(msg);
    });
    this.#ws.addEventListener("close", (e) => {
      secret = "";
      clearInterval(this.#ping);
      for (const p of this.#pending.values()) {
        clearTimeout(p.timer);
        p.reject(new Error("the connection closed before the computer answered"));
      }
      this.#pending.clear();
      onClose(closeReason(e.code));
    });
  }

  /** @param {ClientMsg} m */
  #send(m) {
    if (this.#ws.readyState === 1) this.#ws.send(JSON.stringify(m));
  }

  /** @param {Extract<ServerMsg, { type: "command_result" }>} m */
  #settle(m) {
    const p = this.#pending.get(m.id);
    if (!p) return;
    this.#pending.delete(m.id);
    clearTimeout(p.timer);
    if (m.ok) p.resolve();
    else p.reject(new Error(m.reason ?? "the computer refused"));
  }

  /** @param {string} computerId */
  watch(computerId) {
    this.#send({ type: "watch", computerId });
  }

  /**
   * Send one command; resolves when the computer did it, rejects with why it did not.
   * @param {string} computerId
   * @param {RemoteCommand} command
   * @returns {Promise<void>}
   */
  command(computerId, command) {
    const id = `web-${Date.now().toString(36)}-${++this.#next}`;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#pending.delete(id);
        reject(new Error("the computer did not answer in time"));
      }, COMMAND_TIMEOUT_MS);
      this.#pending.set(id, { resolve, reject, timer });
      this.#send({ type: "command", id, computerId, command });
    });
  }

  close() {
    this.#ws.close(1000);
  }
}
