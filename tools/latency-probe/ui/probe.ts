// Clicks through the technician's viewer and takes the time until the video
// shows the effect. Times are in ms, from `performance.now()`.

import { ViewerPeer } from "../../../apps/technician/src/viewer/peer";

type Rgb = [number, number, number];

/** What to do, decided by `profile.rs`. */
interface Plan {
  samples: number;
  warmUpMs: number;
  /** A sample not seen by then is lost. */
  timeoutMs: number;
  /** No more samples are started after this. */
  budgetMs: number;
  gapMs: [number, number];
  /** Centre of the window to click, `0..=65535` on each axis. */
  target: [number, number];
  /** Colours to compare instead of taking times. */
  colours: Rgb[];
}

/** One image, as `requestVideoFrameCallback` describes it. */
interface Shown {
  rtpTimestamp: number;
  receivedAt: number;
  decodeMs: number;
  presentedAt: number;
  displayAt: number;
  /** How many were presented without being reported here just before it. */
  skipped: number;
}

/** What is noted down of every image, to work out the delay at any moment. */
type Noted = Pick<Shown, "rtpTimestamp" | "displayAt" | "skipped">;

interface Sample {
  sentAt: number;
  shown: Shown | null;
}

declare const __TAURI__: {
  core: { invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> };
};
const { invoke } = __TAURI__.core;

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const between = ([min, max]: [number, number]) => min + Math.random() * (max - min);

const video = document.querySelector("video")!;
// On the graphics card: otherwise every read copies the whole image from it,
// which took up to 480 ms and delayed the images that came next.
const pixel = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: false })!;

// `ViewerPeer` rightly keeps its connection to itself, and the breakdown needs
// numbers that it does not give.
let connection: RTCPeerConnection | undefined;
globalThis.RTCPeerConnection = class extends RTCPeerConnection {
  constructor(config?: RTCConfiguration) {
    super(config);
    connection = this;
  }
};

/** Colour of the image at the centre of the window that receives the clicks. */
function colourAt([x, y]: [number, number]): Rgb {
  const left = Math.floor((x / 65535) * video.videoWidth);
  const top = Math.floor((y / 65535) * video.videoHeight);
  pixel.drawImage(video, left, top, 1, 1, 0, 0, 1, 1);
  const [r, g, b] = pixel.getImageData(0, 0, 1, 1).data;
  return [r!, g!, b!];
}

/** The window shows the number of clicks, modulo 8, as one bit per component. */
const codeOf = ([r, g, b]: Rgb) => (r > 127 ? 4 : 0) + (g > 127 ? 2 : 0) + (b > 127 ? 1 : 0);

/** Difference between the clock of the host and `performance.now()`, and the
 * most that it may be wrong. */
async function compareClocks(): Promise<{ offsetMs: number; errorMs: number }> {
  let best = { offsetMs: 0, errorMs: Infinity };
  for (let i = 0; i < 100; i++) {
    const before = performance.now();
    const host = await invoke<number>("clock");
    const after = performance.now();
    const errorMs = (after - before) / 2;
    if (errorMs < best.errorMs) best = { offsetMs: host - (before + after) / 2, errorMs };
  }
  return best;
}

/** Everything shown, in order, and who waits for which colour. */
class Watcher {
  presented = 0;
  readonly images: Noted[] = [];
  /** Time spent on each reading of a colour, to see that it does not disturb. */
  readonly readsMs: number[] = [];
  #wanted: { code: number; found: (shown: Shown) => void } | undefined;

  constructor(readonly target: [number, number]) {
    const next: VideoFrameRequestCallback = (_now, m) => {
      video.requestVideoFrameCallback(next);
      const shown = {
        rtpTimestamp: m.rtpTimestamp ?? 0,
        receivedAt: m.receiveTime ?? 0,
        decodeMs: (m.processingDuration ?? 0) * 1000,
        presentedAt: m.presentationTime,
        displayAt: m.expectedDisplayTime,
        skipped: m.presentedFrames - this.presented - 1,
      };
      this.presented = m.presentedFrames;
      const { rtpTimestamp, displayAt, skipped } = shown;
      this.images.push({ rtpTimestamp, displayAt, skipped });
      if (!this.#wanted) return;
      // The times above are already taken: reading the colour cannot add to them.
      const before = performance.now();
      const code = codeOf(colourAt(this.target));
      this.readsMs.push(performance.now() - before);
      if (code === this.#wanted.code) this.#wanted.found(shown);
    };
    video.requestVideoFrameCallback(next);
  }

  /** The first image with that colour, or `null` if there is none in time. */
  async see(code: number, timeoutMs: number): Promise<Shown | null> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const shown = await new Promise<Shown | null>((resolve) => {
      this.#wanted = { code, found: resolve };
      timer = setTimeout(() => resolve(null), timeoutMs);
    });
    clearTimeout(timer);
    this.#wanted = undefined;
    return shown;
  }
}

async function connect(): Promise<ViewerPeer> {
  const peer = new ViewerPeer([], video);
  const connected = new Promise<void>((resolve, reject) => {
    peer.onState = (s) => {
      if (s === "connected") resolve();
      if (s === "lost") reject(new Error("connection lost"));
    };
  });
  await peer.acceptAnswer(await invoke<string>("connect", { offer: await peer.createOffer() }));
  await connected;
  peer.onState = (s) => {
    if (s === "lost") void invoke("fail", { reason: "connection lost" });
  };
  return peer;
}

const encoder = new TextEncoder();
const bytes = (message: object) => encoder.encode(JSON.stringify(message));

async function takeSamples(peer: ViewerPeer, plan: Plan, watcher: Watcher) {
  const [x, y] = plan.target;
  const samples: Sample[] = [];
  const start = { at: performance.now(), presented: watcher.presented };
  while (samples.length < plan.samples && performance.now() - start.at < plan.budgetMs) {
    // Never in step with the screen.
    await sleep(between(plan.gapMs));
    const seen = watcher.see((samples.length + 1) % 8, plan.timeoutMs);
    const sentAt = performance.now();
    peer.send("pointer", bytes({ type: "mouseMove", x, y }));
    peer.send("input", bytes({ type: "mouseButton", button: 0, down: true }));
    peer.send("input", bytes({ type: "mouseButton", button: 0, down: false }));
    samples.push({ sentAt, shown: await seen });
  }
  const tookMs = performance.now() - start.at;
  return { samples, startedAt: start.at, tookMs, fps: ((watcher.presented - start.presented) * 1000) / tookMs };
}

/** Each colour painted by the host, as the page reads it and as the monitor
 * gets it. */
async function compareColours(plan: Plan) {
  const seen: { painted: Rgb; page: Rgb; monitor: Rgb }[] = [];
  for (const painted of plan.colours) {
    await invoke("paint", { colour: painted });
    // A large image on a slow estimate can take more than a second to arrive.
    await sleep(2000);
    seen.push({ painted, page: colourAt(plan.target), monitor: await invoke<Rgb>("shown") });
  }
  return seen;
}

/** Numbers of the browser about the whole session. */
async function receiverStats() {
  for (const entry of (await connection!.getStats()).values()) {
    if (entry.type !== "inbound-rtp" || entry.kind !== "video") continue;
    return {
      size: [entry.frameWidth, entry.frameHeight],
      framesDecoded: entry.framesDecoded,
      framesDropped: entry.framesDropped,
      keyFramesDecoded: entry.keyFramesDecoded,
      packetsLost: entry.packetsLost,
      nackCount: entry.nackCount,
      jitterBufferMeanMs: (entry.jitterBufferDelay * 1000) / entry.jitterBufferEmittedCount,
    };
  }
  return null;
}

async function main() {
  const plan = await invoke<Plan>("plan");
  const watcher = new Watcher(plan.target);
  const peer = await connect();
  const clocks = await compareClocks();
  await sleep(plan.warmUpMs);
  const colours = await compareColours(plan);
  const timing = plan.colours.length ? null : await takeSamples(peer, plan, watcher);
  const report = {
    colours,
    timing,
    clocks,
    images: watcher.images,
    readsMs: watcher.readsMs,
    viewerStats: await peer.stats(),
    receiver: await receiverStats(),
  };
  peer.close();
  await invoke("finish", { report });
}

main().catch((e: unknown) => invoke("fail", { reason: String(e) }));
