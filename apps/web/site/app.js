import { Board } from "./board.js";
import { Viewer } from "./client.js";
import { approvalsList, boardTable, computersList, killSwitch, signInForm } from "./view.js";

/** @typedef {import("@rook/protocol").ComputerInfo} ComputerInfo */
/** @typedef {import("@rook/protocol").RemoteCommand} RemoteCommand */

/**
 * Wire the page. Everything the browser provides is passed in so a test can supply its own.
 * @param {{ doc: Document, url: string, WebSocketImpl?: typeof WebSocket, now?: () => number }} env
 */
export function start({ doc, url, WebSocketImpl, now = Date.now }) {
  const app = /** @type {HTMLElement} */ (doc.getElementById("app"));
  const status = /** @type {HTMLElement} */ (doc.getElementById("status"));
  /** @type {Viewer | null} */
  let viewer = null;
  /** @type {ComputerInfo[]} */
  let computers = [];
  /** @type {ComputerInfo | null} */
  let selected = null;
  let board = new Board();

  /** @param {string} text */
  const say = (text) => {
    status.textContent = text;
  };

  /** @param {RemoteCommand} command @param {string} done */
  const send = async (command, done) => {
    if (!viewer || !selected) return;
    say("Sending…");
    try {
      await viewer.command(selected.computerId, command);
      say(done);
    } catch (e) {
      say(`Not done: ${e instanceof Error ? e.message : String(e)}`);
    }
  };

  const actions = {
    approve: (/** @type {{id: string}} */ a) =>
      send({ kind: "approve", approvalId: a.id }, "Approved once."),
    deny: (/** @type {{id: string}} */ a) => send({ kind: "deny", approvalId: a.id }, "Denied."),
    stop: (/** @type {{id: string}} */ c) =>
      send({ kind: "stop", sessionId: c.id }, "Asked the session to stop."),
    kill: (/** @type {{id: string}} */ c) =>
      send({ kind: "kill", sessionId: c.id }, "Killed the session."),
    stopAll: () => send({ kind: "stop_all" }, "Stopped every session."),
  };

  const draw = () => {
    app.replaceChildren(
      computersList(doc, computers, selected?.computerId ?? null, (c) => {
        selected = c;
        board = new Board();
        viewer?.watch(c.computerId);
        say(`Watching ${c.name}…`);
        draw();
      }),
    );
    if (!selected) return;
    if (!board.hasSnapshot()) {
      const wait = doc.createElement("p");
      wait.textContent = "Waiting for the computer's board…";
      app.append(wait);
      return;
    }
    app.append(
      approvalsList(doc, board.approvals(), actions, now()),
      boardTable(doc, board.cards(), actions),
      killSwitch(doc, actions.stopAll),
    );
  };

  const signedOut = () => {
    viewer = null;
    computers = [];
    selected = null;
    board = new Board();
    app.replaceChildren(signInForm(doc, connect));
  };

  /** @param {string} token */
  const connect = (token) => {
    say("Connecting…");
    viewer = new Viewer({
      url,
      token,
      WebSocketImpl,
      onMessage: (m) => {
        if (m.type === "ready") say("Signed in.");
        else if (m.type === "error") say(`The relay said: ${m.message}`);
        else if (m.type === "computers") {
          computers = m.computers;
          if (selected) {
            const again = computers.find((c) => c.computerId === selected?.computerId);
            if (again) selected = again;
          }
          draw();
        } else if (selected && board.apply(selected.computerId, m)) draw();
      },
      onClose: (reason) => {
        say(`Disconnected: ${reason}`);
        signedOut();
      },
    });
  };

  signedOut();
}
