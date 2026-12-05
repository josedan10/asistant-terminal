import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const root = resolve(import.meta.dirname, "../../..");
const read = (p: string) => readFileSync(resolve(root, p), "utf8");
const dockerfile = read("deploy/relay/Dockerfile");
const fly = read("deploy/relay/fly.toml");
const relayMain = read("crates/rook-relay/src/main.rs");
const relayServer = read("crates/rook-relay/src/server.rs");

/** Lines of the file without comments. */
const code = (text: string) =>
  text
    .split("\n")
    .filter((l) => !l.trim().startsWith("#"))
    .join("\n");

describe("relay deployment files", () => {
  it("pins every base image by digest", () => {
    const froms = code(dockerfile)
      .split("\n")
      .filter((l) => /^FROM\s/i.test(l));
    expect(froms.length).toBeGreaterThanOrEqual(2);
    for (const f of froms) expect(f).toMatch(/@sha256:[0-9a-f]{64}/);
  });

  it("builds from the lockfile and runs as a non-root user", () => {
    const d = code(dockerfile);
    expect(d).toMatch(/cargo build --release --locked -p rook-relay/);
    expect(d).toMatch(/^USER nonroot$/m);
    expect(d).not.toMatch(/^USER\s+(root|0)\b/m);
    expect(d).toMatch(/^ENTRYPOINT \["\/usr\/local\/bin\/rook-relay"\]$/m);
  });

  it("keeps secrets and personal values out of fly.toml", () => {
    const f = code(fly);
    for (const bad of [
      /postgres(ql)?:\/\//i,
      /eyJ[A-Za-z0-9_-]{10,}/,
      /rk[dp]_[0-9a-f]{8}/,
      /service_role/i,
    ]) {
      expect(f).not.toMatch(bad);
    }
    // The database URL and the anon key are secrets set with `fly secrets`, never [env] values.
    expect(f).not.toMatch(/ROOK_RELAY_DATABASE_URL\s*=/);
    expect(f).not.toMatch(/ROOK_RELAY_WEB_SUPABASE_ANON_KEY\s*=/);
  });

  it("only sets settings the relay actually has", () => {
    const known = new Set(relayMain.match(/ROOK_RELAY_[A-Z_]+/g));
    const used = code(fly).match(/ROOK_RELAY_[A-Z_]+/g) ?? [];
    expect(used.length).toBeGreaterThan(0);
    for (const name of used) expect(known.has(name), name).toBe(true);
  });

  it("uses the client-address header Fly sets, so pairing limits are per client", () => {
    expect(code(fly)).toMatch(/ROOK_RELAY_CLIENT_IP_HEADER\s*=\s*"fly-client-ip"/);
  });

  it("agrees with itself about the port", () => {
    const port = /internal_port\s*=\s*(\d+)/.exec(fly)?.[1];
    expect(port).toBeDefined();
    expect(dockerfile).toContain(`EXPOSE ${port}`);
    expect(dockerfile).toContain(`ROOK_RELAY_BIND=0.0.0.0:${port}`);
  });

  it("gets the signing keys from an https address, with no key file that could conflict", () => {
    const url = /ROOK_RELAY_JWKS_URL\s*=\s*"([^"]+)"/.exec(code(fly))?.[1];
    expect(url).toMatch(/^https:\/\//);
    // The relay refuses to start when both a key file and a key address are given.
    expect(code(dockerfile)).not.toContain("ROOK_RELAY_JWKS_FILE");
    expect(code(fly)).not.toContain("ROOK_RELAY_JWKS_FILE");
    expect(code(fly)).not.toMatch(/\[\[files\]\]/);
  });

  it("forces https, never idles the machine out, and checks a route the relay serves", () => {
    const f = code(fly);
    expect(f).toMatch(/force_https\s*=\s*true/);
    expect(f).toMatch(/auto_stop_machines\s*=\s*"off"/);
    expect(f).toMatch(/min_machines_running\s*=\s*[1-9]/);
    const path = /path\s*=\s*"([^"]+)"/.exec(f)?.[1];
    expect(path).toBe("/healthz");
    expect(relayServer).toContain(`.route("${path}"`);
  });

  it("keeps secrets out of the build context", () => {
    const ignore = read(".dockerignore").split("\n");
    for (const p of [".git", ".env", ".env.*", "**/node_modules", "**/target"]) {
      expect(ignore).toContain(p);
    }
  });
});
