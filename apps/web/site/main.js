import { start } from "./app.js";

// The relay serves this page, so its WebSocket is on the same host (TLS follows the page's).
const url = new URL("/ws", location.href);
url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
start({ doc: document, url: url.href });
