import { readFileSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";

/**
 * Sanitizes raw agent captures before they become committed fixtures (the repo is public).
 * Every JSON string (keys and values) is scrubbed; the line structure stays valid JSONL.
 */
export interface SanitizeContext {
  user: string;
  /** Absolute path of the throwaway repo the capture ran in; replaced by <WORKSPACE>. */
  workspace?: string;
}

/** Lists that describe the user's personal setup, not the protocol: reduced to a count. */
const PERSONAL_SETUP_KEYS = new Set([
  "skills",
  "plugins",
  "slash_commands",
  "terminal_slash_commands",
  "agents",
  "memory_paths",
  "additional_directories",
  "availableCommands", // ACP (Grok): user skills + plugin commands
  "commands", // Grok headless available_commands: user skills + plugin commands
]);

export interface FixtureHeader {
  agent: string;
  version: string;
  capturedAt: string;
  command: string;
}

const SECRET_PATTERNS: RegExp[] = [
  /\bsk-[A-Za-z0-9_-]{20,}/g, // OpenAI / Anthropic style
  /\bgh[pousr]_[A-Za-z0-9]{30,}/g, // GitHub tokens
  /\bgithub_pat_[A-Za-z0-9_]{40,}/g,
  /\bAKIA[0-9A-Z]{16}\b/g, // AWS access key id
  /\bxox[abprs]-[A-Za-z0-9-]{10,}/g, // Slack
  /\bAIza[0-9A-Za-z_-]{35}\b/g, // Google API key
  /(?<=Bearer\s+)[A-Za-z0-9._~+/-]{20,}=*/g,
  /\b[a-f0-9]{32,}\b/gi, // long hex secrets (also hashes; harmless to redact)
];
const EMAIL = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g;
const HOME = /\/(?:Users|home)\/[^/\s"']+/g;
/** Home dirs flattened into a path segment, e.g. `-Users-alice-Code-x` (tool cache dirs). */
const ENCODED_HOME = /-(?:Users|home)-[A-Za-z0-9._]+(?=-)/g;

/** Fixed pattern (no regex built from input): words are compared to the username. */
const WORD = /[A-Za-z0-9_]+/g;
const isUser = (word: string, ctx: SanitizeContext) => ctx.user.length >= 3 && word === ctx.user;

export function sanitizeText(text: string, ctx: SanitizeContext): string {
  let out = text;
  if (ctx.workspace) {
    out = out.split(ctx.workspace).join("<WORKSPACE>");
    // Tools like Claude Code name per-project dirs by replacing "/" and "." with "-".
    out = out.split(ctx.workspace.replace(/[/.]/g, "-")).join("<WORKSPACE>");
  }
  out = out.replace(HOME, "<HOME>").replace(ENCODED_HOME, "-<HOME>").replace(EMAIL, "<EMAIL>");
  for (const re of SECRET_PATTERNS) out = out.replace(re, "<REDACTED>");
  out = out.replace(WORD, (w) => (isUser(w, ctx) ? "<USER>" : w));
  return out;
}

/** Returns the substrings the sanitizer would remove (used by fixture tests). */
export function leaks(text: string, ctx: SanitizeContext): string[] {
  const found: string[] = [];
  for (const re of [HOME, ENCODED_HOME, EMAIL, ...SECRET_PATTERNS])
    found.push(...(text.match(re) ?? []));
  found.push(...(text.match(WORD) ?? []).filter((w) => isUser(w, ctx)));
  return found;
}

function walk(value: unknown, ctx: SanitizeContext): unknown {
  if (typeof value === "string") return sanitizeText(value, ctx);
  if (Array.isArray(value)) return value.map((v) => walk(v, ctx));
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value).map(([k, v]) => [
        sanitizeText(k, ctx),
        PERSONAL_SETUP_KEYS.has(k) && Array.isArray(v)
          ? [`<redacted: ${v.length} items>`]
          : walk(v, ctx),
      ]),
    );
  }
  return value;
}

export function sanitizeCapture(raw: string, header: FixtureHeader, ctx: SanitizeContext): string {
  const out = [JSON.stringify({ _fixture: header })];
  raw.split("\n").forEach((line, i) => {
    if (!line.trim()) return;
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch {
      throw new Error(`line ${i + 1} is not JSON; fixtures must be JSONL`);
    }
    out.push(JSON.stringify(walk(parsed, ctx)));
  });
  return `${out.join("\n")}\n`;
}

/** CLI: sanitize <raw> <out> <agent> <version> [command] [workspace] */
export function sanitizeFile(args: string[]): { ok: boolean; violations: string[] } {
  const [raw, out, agent, version, command = "", workspace] = args;
  if (!raw || !out || !agent || !version) {
    return {
      ok: false,
      violations: ["usage: sanitize <raw> <out> <agent> <version> [command] [workspace]"],
    };
  }
  const ctx = { user: userInfo().username, ...(workspace ? { workspace } : {}) };
  const header = {
    agent,
    version,
    capturedAt: new Date().toISOString().slice(0, 10),
    command: sanitizeText(command, ctx),
  };
  const text = sanitizeCapture(readFileSync(raw, "utf8"), header, ctx);
  writeFileSync(out, text);
  const remaining = leaks(text, ctx);
  return {
    ok: remaining.length === 0,
    violations: remaining.map((l) => `still present after sanitizing: ${l}`),
  };
}
