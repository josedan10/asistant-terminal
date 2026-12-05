/** @typedef {import("@rook/protocol").ServerMsg} ServerMsg */
/** @typedef {import("@rook/protocol").RemoteCard} RemoteCard */
/** @typedef {import("@rook/protocol").RemoteApproval} RemoteApproval */

/** One computer's board, kept current from the relay's snapshot and deltas. */
export class Board {
  /** @type {Map<string, RemoteCard>} */
  #cards = new Map();
  /** @type {RemoteApproval[]} */
  #approvals = [];
  /** @type {number | null} */
  #seq = null;

  /**
   * Fold in a message about `computerId`; anything about another computer is ignored.
   * Returns whether something visible changed.
   * @param {string} computerId
   * @param {ServerMsg} msg
   */
  apply(computerId, msg) {
    if (msg.type === "snapshot" && msg.computerId === computerId) {
      this.#cards = new Map(msg.cards.map((c) => [c.id, c]));
      this.#seq = msg.seq;
      return true;
    }
    if (msg.type === "delta" && msg.computerId === computerId) {
      // A delta before any snapshot, or one that is not newer, says nothing reliable.
      if (this.#seq === null || msg.seq <= this.#seq) return false;
      this.#seq = msg.seq;
      for (const id of msg.removed) this.#cards.delete(id);
      for (const c of msg.cards) this.#cards.set(c.id, c);
      return true;
    }
    if (msg.type === "approvals" && msg.computerId === computerId) {
      this.#approvals = msg.items;
      return true;
    }
    return false;
  }

  /** Oldest first, like the terminal viewer. */
  cards() {
    return [...this.#cards.values()].sort(
      (a, b) => a.createdAt - b.createdAt || (a.id < b.id ? -1 : 1),
    );
  }

  approvals() {
    return this.#approvals;
  }

  hasSnapshot() {
    return this.#seq !== null;
  }
}
