import { clear, show } from "./render";

type ChannelName = "pointer" | "input" | "control";
type ViewerState = "connecting" | "connected" | "lost";

/** Longest wait for addresses to put in the offer, as a relay may not answer. */
const GATHERING_LIMIT_MS = 2000;

/**
 * The technician's side of the WebRTC connection: receives the screen into a
 * `<video>` and opens the three data channels.
 *
 * It logs nothing. Whoever uses it must check where an answer comes from before
 * accepting it.
 */
export class ViewerPeer {
  onControl: (data: Uint8Array) => void = () => {};
  onState: (s: ViewerState) => void = () => {};

  readonly #pc: RTCPeerConnection;
  readonly #video: HTMLVideoElement;
  readonly #receiver: RTCRtpReceiver;
  readonly #channels: Record<ChannelName, RTCDataChannel>;
  /** Aborted by `close`; every listener goes with it. */
  readonly #closing = new AbortController();
  #state: ViewerState | undefined;

  constructor(ice: RTCIceServer[], video: HTMLVideoElement) {
    this.#pc = new RTCPeerConnection({ iceServers: ice });
    this.#video = video;
    try {
      const transceiver = this.#pc.addTransceiver("video", { direction: "recvonly" });
      transceiver.setCodecPreferences(h264Only());
      this.#receiver = transceiver.receiver;
      // Show each image as soon as possible, at the price of less smoothness.
      this.#receiver.jitterBufferTarget = 0;
      this.#channels = {
        // Only the last position matters, so nothing waits for a lost one.
        pointer: this.#pc.createDataChannel("pointer", { ordered: false, maxRetransmits: 0 }),
        input: this.#pc.createDataChannel("input"),
        control: this.#pc.createDataChannel("control"),
      };
    } catch (e) {
      this.#pc.close();
      throw e;
    }

    const { signal } = this.#closing;
    this.#channels.control.binaryType = "arraybuffer";
    this.#channels.control.addEventListener(
      "message",
      ({ data }: MessageEvent<unknown>) => {
        if (data instanceof ArrayBuffer) this.onControl(new Uint8Array(data));
      },
      { signal },
    );
    this.#pc.addEventListener("connectionstatechange", () => this.#reportState(), { signal });
    show(video, this.#receiver.track);
  }

  /** The offer, with the addresses found in up to 2 s. */
  async createOffer(): Promise<string> {
    await this.#pc.setLocalDescription();
    await this.#gathered();
    const offer = this.#pc.localDescription;
    if (!offer) throw new Error("the browser gave no offer");
    return offer.sdp;
  }

  async acceptAnswer(sdp: string): Promise<void> {
    await this.#pc.setRemoteDescription({ type: "answer", sdp });
  }

  /** Does nothing if the channel is not open. */
  send(ch: ChannelName, data: Uint8Array): void {
    const channel = this.#channels[ch];
    if (channel.readyState === "open") channel.send(data as Uint8Array<ArrayBuffer>);
  }

  /** Zero and `false` for what is not known yet. */
  async stats(): Promise<{ rttMs: number; fps: number; relayed: boolean }> {
    const report = await this.#pc.getStats();
    const result = { rttMs: 0, fps: 0, relayed: false };
    for (const entry of report.values()) {
      if (entry.type === "inbound-rtp" && entry.kind === "video") {
        result.fps = entry.framesPerSecond ?? 0;
      } else if (entry.type === "transport") {
        const pair = report.get(entry.selectedCandidatePairId);
        if (!pair) continue;
        result.rttMs = (pair.currentRoundTripTime ?? 0) * 1000;
        result.relayed = [pair.localCandidateId, pair.remoteCandidateId].some(
          (id) => report.get(id)?.candidateType === "relay",
        );
      }
    }
    return result;
  }

  /** Ends the connection. Nothing is reported after it. */
  close(): void {
    this.#closing.abort();
    for (const channel of Object.values(this.#channels)) channel.close();
    this.#receiver.track.stop();
    this.#pc.close();
    clear(this.#video);
  }

  #reportState(): void {
    const state = viewerState(this.#pc.connectionState);
    if (!state || state === this.#state) return;
    this.#state = state;
    this.onState(state);
  }

  #gathered(): Promise<void> {
    const { signal } = this.#closing;
    return new Promise((resolve, reject) => {
      const finished = new AbortController();
      const finish = (settle: () => void) => {
        clearTimeout(timer);
        finished.abort();
        settle();
      };
      const check = () => {
        if (signal.aborted) finish(() => reject(new Error("closed")));
        else if (this.#pc.iceGatheringState === "complete") finish(resolve);
      };
      const timer = setTimeout(() => finish(resolve), GATHERING_LIMIT_MS);
      this.#pc.addEventListener("icegatheringstatechange", check, { signal: finished.signal });
      signal.addEventListener("abort", check, { signal: finished.signal });
      check();
    });
  }
}

function viewerState(state: RTCPeerConnectionState): ViewerState | undefined {
  switch (state) {
    case "new":
      return undefined;
    case "connecting":
    case "connected":
      return state;
    default:
      return "lost";
  }
}

/** H.264 is the only video that the client PC sends. RTX is not another one: it
 * is how packets that got lost are sent again. */
function h264Only(): RTCRtpCodec[] {
  const codecs = RTCRtpReceiver.getCapabilities("video")?.codecs ?? [];
  const named = (name: string) => codecs.filter((c) => c.mimeType.toLowerCase() === name);
  const h264 = named("video/h264");
  if (h264.length === 0) throw new Error("this browser cannot receive H.264");
  return [...h264, ...named("video/rtx")];
}
