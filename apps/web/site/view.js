import { clean, duration, money } from "./format.js";

/** @typedef {import("@rook/protocol").ComputerInfo} ComputerInfo */
/** @typedef {import("@rook/protocol").RemoteCard} RemoteCard */
/** @typedef {import("@rook/protocol").RemoteApproval} RemoteApproval */

// Everything below builds nodes and sets textContent. Markup is never parsed from a string, so text an
// agent wrote can never become markup.

/**
 * @param {Document} doc
 * @param {string} tag
 * @param {string} [text]
 * @param {string} [cls]
 */
function el(doc, tag, text, cls) {
  const n = doc.createElement(tag);
  if (text !== undefined) n.textContent = text;
  if (cls) n.className = cls;
  return n;
}

/**
 * @param {Document} doc
 * @param {string} label
 * @param {() => void} onClick
 * @param {{ disabled?: boolean, title?: string, danger?: boolean }} [o]
 */
function button(doc, label, onClick, o = {}) {
  const b = /** @type {HTMLButtonElement} */ (el(doc, "button", label, o.danger ? "danger" : ""));
  b.type = "button";
  b.disabled = o.disabled === true;
  if (o.title) b.title = o.title;
  b.addEventListener("click", onClick);
  return b;
}

/**
 * The sign-in form: the token is read once and the field is emptied at once.
 * @param {Document} doc
 * @param {(token: string) => void} onSubmit
 */
export function signInForm(doc, onSubmit) {
  const form = el(doc, "form");
  const label = el(doc, "label", "Access token");
  const input = /** @type {HTMLInputElement} */ (el(doc, "input"));
  input.type = "password";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.required = true;
  label.append(input);
  const go = /** @type {HTMLButtonElement} */ (el(doc, "button", "Connect"));
  go.type = "submit";
  form.append(
    label,
    go,
    el(
      doc,
      "p",
      "The token stays in this page's memory only. Closing or reloading the page forgets it.",
      "hint",
    ),
  );
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const t = input.value.trim();
    input.value = "";
    if (t !== "") onSubmit(t);
  });
  return form;
}

/**
 * @param {Document} doc
 * @param {ComputerInfo[]} computers
 * @param {string | null} selected
 * @param {(c: ComputerInfo) => void} onPick
 */
export function computersList(doc, computers, selected, onPick) {
  const ul = el(doc, "ul", undefined, "computers");
  if (computers.length === 0) {
    return el(doc, "p", "No computers are paired to this account yet.", "hint");
  }
  for (const c of computers) {
    const li = el(doc, "li");
    const b = button(
      doc,
      `${clean(c.name)} · ${c.online ? "online" : "offline"}`,
      () => onPick(c),
      { disabled: !c.online },
    );
    if (c.computerId === selected) b.setAttribute("aria-current", "true");
    li.append(b);
    ul.append(li);
  }
  return ul;
}

/**
 * @typedef {object} Actions
 * @property {(a: RemoteApproval) => void} approve
 * @property {(a: RemoteApproval) => void} deny
 * @property {(c: RemoteCard) => void} stop
 * @property {(c: RemoteCard) => void} kill
 * @property {() => void} stopAll
 */

/**
 * @param {Document} doc
 * @param {RemoteApproval[]} approvals
 * @param {Actions} actions
 * @param {number} now
 */
export function approvalsList(doc, approvals, actions, now) {
  const sec = el(doc, "section");
  sec.setAttribute("aria-label", "Waiting for an answer");
  sec.append(el(doc, "h2", "Waiting for an answer"));
  if (approvals.length === 0) {
    sec.append(el(doc, "p", "Nothing is waiting.", "hint"));
    return sec;
  }
  for (const a of approvals) {
    const box = el(doc, "div", undefined, `approval risk-${clean(a.risk)}`);
    box.append(
      el(doc, "p", `${clean(a.tool)}: ${clean(a.action)}`, "action"),
      el(
        doc,
        "p",
        `${clean(a.agent)} · session ${clean(a.sessionId)} · expires in ${duration(a.expiresAt - now)}`,
        "hint",
      ),
    );
    const row = el(doc, "div", undefined, "row");
    row.append(
      button(doc, "Approve once", () => actions.approve(a), {
        disabled: !a.canAllow,
        title: a.canAllow ? "" : "The agent offered no one-time allow; this can only be denied.",
      }),
      button(doc, "Deny", () => actions.deny(a), { danger: true }),
    );
    if (!a.canAllow) row.append(el(doc, "span", "can only be denied", "hint"));
    box.append(row);
    sec.append(box);
  }
  return sec;
}

/**
 * @param {Document} doc
 * @param {RemoteCard[]} cards
 * @param {Actions} actions
 */
export function boardTable(doc, cards, actions) {
  const sec = el(doc, "section");
  sec.setAttribute("aria-label", "Sessions");
  sec.append(el(doc, "h2", "Sessions"));
  if (cards.length === 0) {
    sec.append(el(doc, "p", "No sessions.", "hint"));
    return sec;
  }
  const table = el(doc, "table");
  const head = el(doc, "tr");
  for (const h of ["Session", "Agent", "State", "Cost", "Task", ""]) head.append(el(doc, "th", h));
  table.append(head);
  for (const c of cards) {
    const tr = el(doc, "tr");
    const task = clean(c.task);
    const step = clean(c.step);
    const actionsCell = el(doc, "td");
    actionsCell.append(
      button(doc, "Stop", () => actions.stop(c)),
      button(doc, "Kill", () => actions.kill(c), { danger: true }),
    );
    tr.append(
      el(doc, "td", clean(c.id), "mono"),
      el(doc, "td", clean(c.agent)),
      el(doc, "td", clean(c.state)),
      el(doc, "td", money(c.costUsd + c.costEstimatedUsd)),
      el(doc, "td", step ? `${task} › ${step}` : task),
      actionsCell,
    );
    table.append(tr);
  }
  sec.append(table);
  return sec;
}

/**
 * The kill switch asks twice, in the page, so a slip does not stop everything.
 * @param {Document} doc
 * @param {() => void} stopAll
 */
export function killSwitch(doc, stopAll) {
  const b = button(
    doc,
    "Stop everything",
    () => {
      if (b.dataset.armed === "1") {
        stopAll();
        b.dataset.armed = "";
        b.textContent = "Stop everything";
      } else {
        b.dataset.armed = "1";
        b.textContent = "Really stop every session? Press again";
      }
    },
    { danger: true },
  );
  return b;
}
