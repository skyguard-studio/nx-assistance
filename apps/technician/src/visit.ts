import { budget, decodeControl, TECHNICIAN_FINISHED } from "./control";
import type { HookedKey, Rust } from "./rust";
import type { Event, Problem } from "./state";
import { ViewerCursor } from "./viewer/cursor";
import { ViewerInput } from "./viewer/input";
import { ViewerPeer } from "./viewer/peer";

/** From the answer to a direct connection. */
const CONNECT_WITHIN_MS = 30_000;
/** For the client's PC to hear that the technician has finished. */
const GOODBYE_WITHIN_MS = 500;
const FIGURES_EVERY_MS = 1000;

/**
 * One visit to a client's PC, from its code to its end, whoever ends it. It says
 * how it goes with `tell`, and nothing at all after `ended`.
 */
export class Visit {
  /** Where the image is. The visit gives it the focus once connected, so then it
   * has to be on the page. */
  readonly screen = document.createElement("video");
  readonly #rust: Rust;
  readonly #tell: (event: Event) => void;
  readonly #hasTime = budget();
  #peer: ViewerPeer | undefined;
  #input: ViewerInput | undefined;
  #cursor: ViewerCursor | undefined;
  #patience: ReturnType<typeof setTimeout> | undefined;
  #figures: ReturnType<typeof setInterval> | undefined;
  #isOver = false;
  /** Only once, although it may be asked for from several places. */
  #finishing: Promise<void> | undefined;

  constructor(rust: Rust, tell: (event: Event) => void) {
    this.#rust = rust;
    this.#tell = tell;
  }

  /** The code is given to Rust, and not kept. */
  async start(code: string): Promise<void> {
    this.#tell({ type: "codeSent" });
    // What to say if the browser refuses something that others have sent.
    let problem: Problem = "noService";
    try {
      const ice = await this.#rust.connect(code);
      if (this.#isOver) return this.#rust.finish();
      const peer = this.#open(ice);
      this.#tell({ type: "joined" });
      const offer = await peer.createOffer();
      if (this.#isOver) return;
      problem = "connectionLost";
      const answer = await this.#rust.sendOffer(offer);
      if (this.#isOver) return;
      this.#tell({ type: "accepted" });
      this.#patience = setTimeout(() => this.end("connectionLost"), CONNECT_WITHIN_MS);
      peer.onState = (state) => {
        if (state === "connected") this.#connected(peer, answer.control);
        else if (state === "lost") this.end("connectionLost");
      };
      await peer.acceptAnswer(answer.sdp);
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
    this.#rust.finish();
    clearTimeout(this.#patience);
    clearInterval(this.#figures);
    this.#input?.stop();
    this.#cursor?.stop();
    this.#peer?.close();
    this.#tell({ type: "ended", reason });
  }

  async #finish(): Promise<void> {
    if (this.#isOver) return;
    this.#tell({ type: "finishing" });
    this.#input?.stop();
    await this.#peer?.sayGoodbye(TECHNICIAN_FINISHED, GOODBYE_WITHIN_MS);
    this.end("cancelled");
  }

  #open(ice: RTCIceServer[]): ViewerPeer {
    const peer = new ViewerPeer(ice, this.screen);
    this.#peer = peer;
    peer.onControl = (data) => this.#hear(data);
    peer.onImageFailed = () => this.#tell({ type: "notice", notice: "imageFailed", on: true });
    return peer;
  }

  #connected(peer: ViewerPeer, control: boolean): void {
    // A connection that comes back says so again.
    if (this.#isOver || this.#input) return;
    clearTimeout(this.#patience);
    this.#tell({ type: "connected", control });
    this.#input = new ViewerInput(peer, this.screen, { control });
    this.#cursor = new ViewerCursor(this.screen, { control });
    this.#rust.connected();
    // They are also told when the whole window gains or loses it.
    this.screen.addEventListener("focus", () => this.#rust.imageFocus(true));
    this.screen.addEventListener("blur", () => this.#rust.imageFocus(false));
    this.screen.focus();
    this.#figures = setInterval(async () => {
      const figures = await peer.stats().catch(() => null);
      if (figures && !this.#isOver) this.#tell({ type: "figures", figures });
    }, FIGURES_EVERY_MS);
  }

  #hear(data: Uint8Array): void {
    if (this.#isOver || !this.#hasTime()) return;
    const news = decodeControl(data);
    if (!news) this.#cursor?.hear(data);
    else if (news.type === "end") this.end(news.reason);
    else this.#tell(news);
  }
}
