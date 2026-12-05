/** A WebSocket stand-in that records what the page sends and lets a test play the relay. */
export class FakeSocket extends EventTarget {
  static last: FakeSocket;
  readyState = 0;
  sent: Record<string, unknown>[] = [];
  closedWith: number | undefined;

  constructor(public url: string) {
    super();
    FakeSocket.last = this;
  }

  send(data: string) {
    this.sent.push(JSON.parse(data));
  }

  close(code?: number) {
    this.closedWith = code;
    this.serverClose(code ?? 1000);
  }

  // The "relay" side.
  serverOpen() {
    this.readyState = 1;
    this.dispatchEvent(new Event("open"));
  }

  serverSend(msg: unknown) {
    this.dispatchEvent(
      new MessageEvent("message", { data: typeof msg === "string" ? msg : JSON.stringify(msg) }),
    );
  }

  serverClose(code: number) {
    this.readyState = 3;
    const e = new Event("close") as Event & { code: number };
    e.code = code;
    this.dispatchEvent(e);
  }
}

export const WS = FakeSocket as unknown as typeof WebSocket;
