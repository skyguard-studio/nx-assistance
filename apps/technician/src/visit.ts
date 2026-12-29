import { budget, decodeControl, TECHNICIAN_FINISHED } from "./control";
import type { HookedKey, Rust } from "./rust";
import type { Event, Problem } from "./state";
import { ViewerCursor } from "./viewer/cursor";
import { ViewerInput } from "./viewer/input";
import { ViewerPeer } from "./viewer/peer";

/** From the answer to a direct connection. */
const CONNECT_WITHIN_MS = 30_000;
/** For it to come back after a cut. The client's PC waits as long. */
const RECOVER_WITHIN_MS = 30_000;
/** How long each attempt to come back has before another one takes its place. */
const ATTEMPT_MS = 8000;
/** For the client's PC to hear that the technician has finished. */
const GOODBYE_WITHIN_MS = 500;
const FIGURES_EVERY_MS = 1000;

/**
 * One visit to a client's PC, from its code to its end, whoever ends it. A cut is
 * not the end: it tries to come back. It says how it goes with `tell`, and nothing
 * at all after `ended`.
 */
export class Visit {
  /** Where the image is. The visit gives it the focus once connected, so then it
   * has to be on the page. */
  readonly screen = document.createElement("video");
  readonly #rust: Rust;
  readonly #tell: (event: Event) => void;
  readonly #hasTime = budget();
  #ice: RTCIceServer[] = [];
  /** The connection that counts. What the ones before it say does not. */
  #peer: ViewerPeer | undefined;
  /** These only while it is connected. */
  #input: ViewerInput | undefined;
  #cursor: ViewerCursor | undefined;
  #figures: ReturnType<typeof setInterval> | undefined;
  /** Whether there has been a session, so there is something to come back to. */
  #hasBegun = false;
  /** For there to be a connection. */
  #patience: ReturnType<typeof setTimeout> | undefined;
  /** Until the next attempt to come back. */
  #turn: ReturnType<typeof setTimeout> | undefined;
  #isOver = false;
  /** Only once, although it may be asked for from several places. */
  #finishing: Promise<void> | undefined;

  constructor(rust: Rust, tell: (event: Event) => void) {
    this.#rust = rust;
    this.#tell = tell;
    // They are also told when the whole window gains or loses it.
    this.screen.addEventListener("focus", () => rust.imageFocus(true));
    this.screen.addEventListener("blur", () => rust.imageFocus(false));
  }

  /** The code is given to Rust, and not kept. */
  async start(code: string): Promise<void> {
    this.#tell({ type: "codeSent" });
    // What to say if the browser refuses something that others have sent.
    let problem: Problem = "noService";
    try {
      this.#ice = await this.#rust.connect(code);
      if (this.#isOver) return this.#rust.finish({ lost: false });
      const peer = this.#open();
      this.#tell({ type: "joined" });
      await this.#offer(peer, () => {
        problem = "connectionLost";
        this.#tell({ type: "accepted" });
        this.#patience = setTimeout(() => this.end(problem), CONNECT_WITHIN_MS);
      });
    } catch (error) {
      // Rust says why with a word. The rest are errors of the browser.
      this.end(typeof error === "string" ? (error as Problem) : problem);
    }
  }

  /** A key that Windows has not got. */
  key(key: HookedKey): void {
    this.#input?.key(key);
  }

  /** The technician leaves. It ends once the client's PC knows, or soon. */
  finish(): Promise<void> {
    this.#finishing ??= this.#finish();
    return this.#finishing;
  }

  /** Closes everything, at once. */
  end(reason: Problem): void {
    if (this.#isOver) return;
    this.#isOver = true;
    // Before anything that may fail: it also gives the keyboard back.
    this.#rust.finish({ lost: reason === "connectionLost" });
    clearTimeout(this.#patience);
    this.#disconnect();
    this.#tell({ type: "ended", reason });
  }

  async #finish(): Promise<void> {
    if (this.#isOver) return;
    this.#tell({ type: "finishing" });
    clearTimeout(this.#turn);
    this.#input?.stop();
    await this.#peer?.sayGoodbye(TECHNICIAN_FINISHED, GOODBYE_WITHIN_MS);
    this.end("cancelled");
  }

  #open(): ViewerPeer {
    const peer = new ViewerPeer(this.#ice, this.screen);
    this.#peer = peer;
    peer.onControl = (data) => this.#hear(data);
    peer.onImageFailed = () => this.#tell({ type: "notice", notice: "imageFailed", on: true });
    return peer;
  }

  /** Offers that connection, and makes it with the answer of the client's PC. It
   * does nothing more once there is another one, or none. */
  async #offer(peer: ViewerPeer, accepted: () => void): Promise<void> {
    const offer = await peer.createOffer();
    if (peer !== this.#peer) return;
    const answer = await this.#rust.sendOffer(offer);
    if (peer !== this.#peer) return;
    accepted();
    peer.onState = (state) => {
      if (peer !== this.#peer) return;
      if (state === "connected") this.#connected(peer, answer.control);
      else if (state === "lost") this.#lost();
    };
    await peer.acceptAnswer(answer.sdp);
  }

  #connected(peer: ViewerPeer, control: boolean): void {
    // It may say so again.
    if (this.#input) return;
    clearTimeout(this.#patience);
    clearTimeout(this.#turn);
    this.#tell({ type: "connected", control });
    this.#input = new ViewerInput(peer, this.screen, { control });
    this.#cursor = new ViewerCursor(this.screen, { control });
    this.#rust.connected();
    if (!this.#hasBegun) this.screen.focus();
    // It has not lost it, so nobody else is going to say it.
    else if (document.activeElement === this.screen && document.hasFocus()) this.#rust.imageFocus(true);
    this.#hasBegun = true;
    this.#figures = setInterval(async () => {
      const figures = await peer.stats().catch(() => null);
      if (figures && peer === this.#peer) this.#tell({ type: "figures", figures });
    }, FIGURES_EVERY_MS);
  }

  #lost(): void {
    if (this.#finishing) return this.end("cancelled");
    if (!this.#hasBegun) return this.end("connectionLost");
    // An attempt to come back. The next one is on its way.
    if (!this.#input) return;
    // Before anything that may fail: it gives the keyboard back.
    this.#rust.lost();
    this.#tell({ type: "reconnecting" });
    this.#patience = setTimeout(() => this.end("connectionLost"), RECOVER_WITHIN_MS);
    void this.#comeBack();
  }

  /** Tries with a new connection, and again until there is one. */
  async #comeBack(): Promise<void> {
    this.#disconnect();
    this.#turn = setTimeout(() => void this.#comeBack(), ATTEMPT_MS);
    let peer: ViewerPeer | undefined;
    try {
      peer = this.#open();
      await this.#offer(peer, () => {});
    } catch (error) {
      // With a word of Rust it is over. If it is the browser that has not been
      // able to, it may be the next time.
      if (peer === this.#peer && typeof error === "string") this.end(error as Problem);
    }
  }

  #disconnect(): void {
    clearTimeout(this.#turn);
    clearInterval(this.#figures);
    this.#input?.stop();
    this.#cursor?.stop();
    const peer = this.#peer;
    this.#input = this.#cursor = this.#peer = undefined;
    peer?.close();
  }

  #hear(data: Uint8Array): void {
    if (this.#isOver || !this.#hasTime()) return;
    const news = decodeControl(data);
    if (!news) this.#cursor?.hear(data);
    else if (news.type === "end") this.end(news.reason);
    else this.#tell(news);
  }
}
