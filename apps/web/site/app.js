import { Board } from "./board.js";
import { Viewer } from "./client.js";
import {
  approvalsList,
  boardTable,
  codeForm,
  computersList,
  killSwitch,
  signInForm,
} from "./view.js";

/** @typedef {import("@rook/protocol").ComputerInfo} ComputerInfo */
/** @typedef {import("@rook/protocol").RemoteCommand} RemoteCommand */

/**
 * Wire the page. Everything the browser provides is passed in so a test can supply its own.
 * `auth` is present when the relay has GitHub sign-in configured; `page` is the browser's address
 * bar (its `location` and `history`).
 * @param {{ doc: Document, url: string, WebSocketImpl?: typeof WebSocket, now?: () => number,
 *   auth?: import("./auth.js").Auth | null,
 *   page?: { origin: string, pathname: string, search: string, assign: (u: string) => void,
 *     replace: (u: string) => void } }} env
 */
export function start({ doc, url, WebSocketImpl, now = Date.now, auth = null, page }) {
  /** @type {import("./auth.js").Session | null} */
  let session = null;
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

  /** @param {unknown} e */
  const why = (e) => (e instanceof Error ? e.message : String(e));

  const signedOut = () => {
    viewer = null;
    computers = [];
    selected = null;
    board = new Board();
    /** @type {{ onGithub?: () => void, onReconnect?: () => void }} */
    const options = {};
    if (auth && page) {
      options.onGithub = async () => {
        try {
          say("Going to GitHub…");
          page.assign(await auth.githubUrl(`${page.origin}/`));
        } catch (e) {
          say(`Could not start sign-in: ${why(e)}`);
        }
      };
    }
    if (auth && session) {
      options.onReconnect = async () => {
        try {
          say("Reconnecting…");
          session = await auth.refresh(session?.refreshToken ?? "");
          connect(session.accessToken);
        } catch (e) {
          session = null;
          say(`Please sign in again: ${why(e)}`);
          signedOut();
        }
      };
    }
    app.replaceChildren(signInForm(doc, connect, options));
  };

  /** The second step: an authenticator code, after GitHub. */
  const secondFactor = async () => {
    if (!auth || !session) return;
    /** @type {{ secret: string, uri: string } | null} */
    let enrollment = null;
    let factor = await auth.verifiedTotp(session.accessToken);
    if (!factor) {
      const e = await auth.enroll(session.accessToken);
      factor = e.factorId;
      enrollment = { secret: e.secret, uri: e.uri };
    }
    const factorId = factor;
    say("Enter the code from your authenticator app.");
    app.replaceChildren(
      codeForm(doc, enrollment, async (code) => {
        try {
          session = await auth.verify(session?.accessToken ?? "", factorId, code);
          connect(session.accessToken);
        } catch (e) {
          say(`That did not work: ${why(e)}`);
        }
      }),
    );
  };

  /** GitHub sent the browser back with a one-time code. @param {string} code */
  const finishGithub = async (code) => {
    if (!auth || !page) return;
    // Take the code out of the address bar before anything else.
    page.replace(page.pathname);
    say("Finishing sign-in…");
    try {
      session = await auth.finish(code);
      await secondFactor();
    } catch (e) {
      session = null;
      say(`Sign-in failed: ${why(e)}`);
      signedOut();
    }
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

  const params = new URLSearchParams(page?.search ?? "");
  const code = params.get("code");
  if (auth && page && code) {
    finishGithub(code);
  } else {
    if (page && params.get("error_description")) {
      say(`GitHub sign-in did not finish: ${params.get("error_description")?.slice(0, 160)}`);
    }
    signedOut();
  }
}
