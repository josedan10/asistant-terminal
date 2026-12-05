// Sign-in for the page: GitHub through Supabase with PKCE, then a TOTP code for aal2. Plain fetch
// to the auth API (the one origin the policy allows); no library. Tokens live in the caller's
// memory. The one thing that crosses the trip to GitHub and back is the PKCE verifier, kept in
// sessionStorage for that hop only and deleted the moment it is used.

const VERIFIER_KEY = "rook.pkce";

/** @typedef {{ accessToken: string, refreshToken: string, expiresAt: number }} Session */
/** @typedef {{ factorId: string, uri: string, secret: string }} Enrollment */

/** @param {Uint8Array} bytes */
function base64url(bytes) {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

/**
 * RFC 7636 S256 challenge.
 * @param {string} verifier
 * @param {SubtleCrypto} subtle
 */
export async function challengeFor(verifier, subtle) {
  const digest = await subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  return base64url(new Uint8Array(digest));
}

/** @param {string} s */
const oneLine = (s) => s.replace(/[\p{Cc}\u2028\u2029]+/gu, " ").slice(0, 160);

export class Auth {
  #base;
  #key;
  #fetch;
  #crypto;
  #storage;

  /**
   * @param {object} o
   * @param {string} o.supabaseUrl
   * @param {string} o.anonKey
   * @param {typeof fetch} o.fetchImpl
   * @param {Crypto} [o.crypto]
   * @param {Storage} [o.storage]
   */
  constructor({
    supabaseUrl,
    anonKey,
    fetchImpl,
    crypto = globalThis.crypto,
    storage = globalThis.sessionStorage,
  }) {
    this.#base = `${supabaseUrl.replace(/\/+$/, "")}/auth/v1`;
    this.#key = anonKey;
    this.#fetch = fetchImpl;
    this.#crypto = crypto;
    this.#storage = storage;
  }

  /**
   * Where to send the browser for GitHub. Remembers the verifier for the way back.
   * @param {string} redirectTo
   */
  async githubUrl(redirectTo) {
    const bytes = new Uint8Array(32);
    this.#crypto.getRandomValues(bytes);
    const verifier = base64url(bytes);
    this.#storage.setItem(VERIFIER_KEY, verifier);
    const challenge = await challengeFor(verifier, this.#crypto.subtle);
    const q = new URLSearchParams({
      provider: "github",
      redirect_to: redirectTo,
      code_challenge: challenge,
      code_challenge_method: "s256",
    });
    return `${this.#base}/authorize?${q}`;
  }

  /**
   * Trade the code GitHub's redirect brought back for a session. The verifier is used once.
   * @param {string} code
   * @returns {Promise<Session>}
   */
  async finish(code) {
    const verifier = this.#storage.getItem(VERIFIER_KEY);
    this.#storage.removeItem(VERIFIER_KEY);
    if (!verifier) throw new Error("this sign-in was not started here; start it again");
    return toSession(
      await this.#call("POST", "/token?grant_type=pkce", null, {
        auth_code: code,
        code_verifier: verifier,
      }),
    );
  }

  /** @param {string} refreshToken @returns {Promise<Session>} */
  async refresh(refreshToken) {
    return toSession(
      await this.#call("POST", "/token?grant_type=refresh_token", null, {
        refresh_token: refreshToken,
      }),
    );
  }

  /** The person's verified authenticator, if they have one. @param {string} accessToken */
  async verifiedTotp(accessToken) {
    const user = await this.#call("GET", "/user", accessToken);
    const factor = (Array.isArray(user.factors) ? user.factors : []).find(
      (/** @type {any} */ f) => f.factor_type === "totp" && f.status === "verified",
    );
    return typeof factor?.id === "string" ? factor.id : null;
  }

  /** @param {string} accessToken @returns {Promise<Enrollment>} */
  async enroll(accessToken) {
    const r = await this.#call("POST", "/factors", accessToken, {
      factor_type: "totp",
      friendly_name: "Rook",
    });
    const ok = [r.id, r.totp?.uri, r.totp?.secret].every((v) => typeof v === "string");
    if (!ok) throw new Error("the sign-in server sent something unexpected");
    return { factorId: r.id, uri: r.totp.uri, secret: r.totp.secret };
  }

  /**
   * Answer a code; the session that comes back carries aal2.
   * @param {string} accessToken
   * @param {string} factorId
   * @param {string} code
   * @returns {Promise<Session>}
   */
  async verify(accessToken, factorId, code) {
    const digits = code.trim();
    if (!/^\d{6}$/.test(digits)) throw new Error("the code is six digits");
    if (!/^[A-Za-z0-9-]+$/.test(factorId))
      throw new Error("the sign-in server sent something unexpected");
    const ch = await this.#call("POST", `/factors/${factorId}/challenge`, accessToken, {});
    if (typeof ch.id !== "string") throw new Error("the sign-in server sent something unexpected");
    return toSession(
      await this.#call("POST", `/factors/${factorId}/verify`, accessToken, {
        challenge_id: ch.id,
        code: digits,
      }),
    );
  }

  /**
   * @param {string} method
   * @param {string} path
   * @param {string | null} bearer
   * @param {unknown} [body]
   */
  async #call(method, path, bearer, body) {
    /** @type {Record<string, string>} */
    const headers = { apikey: this.#key };
    if (bearer) headers.authorization = `Bearer ${bearer}`;
    if (body !== undefined) headers["content-type"] = "application/json";
    /** @type {Response} */
    let res;
    try {
      res = await this.#fetch(`${this.#base}${path}`, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
        credentials: "omit",
        redirect: "error",
        referrerPolicy: "no-referrer",
      });
    } catch {
      throw new Error("could not reach the sign-in server");
    }
    /** @type {any} */
    let json = {};
    try {
      json = await res.json();
    } catch {
      // an empty or non-JSON body is handled by the status check below
    }
    if (!res.ok) {
      const why = json?.msg ?? json?.error_description ?? json?.message ?? json?.error;
      throw new Error(typeof why === "string" ? oneLine(why) : "the sign-in server refused");
    }
    return json;
  }
}

/** @param {any} v @returns {Session} */
function toSession(v) {
  if (typeof v?.access_token !== "string" || typeof v?.refresh_token !== "string") {
    throw new Error("the sign-in server sent something unexpected");
  }
  return {
    accessToken: v.access_token,
    refreshToken: v.refresh_token,
    expiresAt: Number(v.expires_at) || 0,
  };
}
