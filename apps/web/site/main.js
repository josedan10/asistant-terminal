import { start } from "./app.js";
import { Auth } from "./auth.js";

// The relay serves this page, so its WebSocket is on the same host (TLS follows the page's).
const url = new URL("/ws", location.href);
url.protocol = location.protocol === "https:" ? "wss:" : "ws:";

/** Sign-in is on when the relay publishes its (public) Supabase settings. */
async function authFromRelay() {
  try {
    const res = await fetch("/config.json", { credentials: "omit" });
    if (!res.ok) return null;
    const cfg = await res.json();
    return new Auth({
      supabaseUrl: cfg.supabaseUrl,
      anonKey: cfg.anonKey,
      fetchImpl: (input, init) => fetch(input, init),
    });
  } catch {
    return null;
  }
}

start({
  doc: document,
  url: url.href,
  auth: await authFromRelay(),
  page: {
    origin: location.origin,
    pathname: location.pathname,
    search: location.search,
    assign: (u) => location.assign(u),
    replace: (u) => history.replaceState(null, "", u),
  },
});
