import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { CURSOR_SLOTS, decodeCursor, ViewerPeer } from "./peer";

type Codec = { mimeType: string; clockRate: number; sdpFmtpLine?: string };

const CODECS: Codec[] = [
  { mimeType: "video/VP8", clockRate: 90000 },
  { mimeType: "video/rtx", clockRate: 90000 },
  { mimeType: "video/VP9", clockRate: 90000, sdpFmtpLine: "profile-id=0" },
  { mimeType: "video/H264", clockRate: 90000, sdpFmtpLine: "packetization-mode=1;profile-level-id=42e01f" },
  { mimeType: "video/AV1", clockRate: 90000 },
  { mimeType: "video/H264", clockRate: 90000, sdpFmtpLine: "packetization-mode=0;profile-level-id=42e01f" },
  { mimeType: "video/red", clockRate: 90000 },
  { mimeType: "video/ulpfec", clockRate: 90000 },
];

class FakeChannel extends EventTarget {
  binaryType = "blob";
  readyState = "connecting";
  sent: Uint8Array[] = [];
  constructor(
    readonly label: string,
    readonly init: RTCDataChannelInit | undefined,
  ) {
    super();
  }
  send(data: Uint8Array) {
    // What a browser does.
    if (this.readyState !== "open") throw new DOMException("not open", "InvalidStateError");
    this.sent.push(data);
  }
  close() {
    this.readyState = "closed";
  }
}

class FakeTransceiver {
  receiver = { jitterBufferTarget: null as number | null, track: { stop: vi.fn() } };
  codecs = CODECS;
  constructor(
    readonly kind: string,
    readonly init: RTCRtpTransceiverInit,
  ) {}
  setCodecPreferences(codecs: Codec[]) {
    this.codecs = codecs;
  }
}

/** Behaves like a browser as far as `ViewerPeer` can tell. */
class FakeConnection extends EventTarget {
  static last: FakeConnection;
  channels: FakeChannel[] = [];
  transceivers: FakeTransceiver[] = [];
  iceGatheringState = "new";
  connectionState = "new";
  signalingState = "stable";
  localDescription: { type: string; sdp: string } | null = null;
  remoteDescription: { type: string; sdp: string } | null = null;
  candidates: string[] = [];
  report = new Map<string, object>();
  closed = false;

  constructor(readonly config: RTCConfiguration) {
    super();
    FakeConnection.last = this;
  }
  createDataChannel(label: string, init?: RTCDataChannelInit) {
    const channel = new FakeChannel(label, init);
    this.channels.push(channel);
    return channel;
  }
  addTransceiver(kind: string, init: RTCRtpTransceiverInit) {
    const transceiver = new FakeTransceiver(kind, init);
    this.transceivers.push(transceiver);
    return transceiver;
  }
  private sdp() {
    const names = this.transceivers[0]!.codecs.map((c, i) => `a=rtpmap:${96 + i} ${c.mimeType.split("/")[1]}/90000`);
    return ["v=0", "m=video 9 UDP/TLS/RTP/SAVPF", ...names, ...this.candidates].join("\r\n");
  }
  async createOffer() {
    return { type: "offer", sdp: this.sdp() };
  }
  async setLocalDescription(description?: { type: string; sdp: string }) {
    this.localDescription = description ?? (await this.createOffer());
    this.iceGatheringState = "gathering";
  }
  async setRemoteDescription(description: { type: string; sdp: string }) {
    this.remoteDescription = description;
  }
  gathered(candidate: string) {
    this.candidates.push(candidate);
    this.localDescription = { type: "offer", sdp: this.sdp() };
  }
  gatheringEnds() {
    this.iceGatheringState = "complete";
    this.dispatchEvent(new Event("icegatheringstatechange"));
  }
  becomes(state: string) {
    this.connectionState = state;
    this.dispatchEvent(new Event("connectionstatechange"));
  }
  async getStats() {
    return this.report;
  }
  close() {
    this.closed = true;
    this.connectionState = "closed";
  }
  channel(label: string) {
    return this.channels.find((c) => c.label === label)!;
  }
}

const HOST = "a=candidate:1 1 udp 1 192.168.0.2 5000 typ host";
let video: HTMLVideoElement;

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("RTCPeerConnection", FakeConnection);
  vi.stubGlobal("RTCRtpReceiver", { getCapabilities: () => ({ codecs: CODECS, headerExtensions: [] }) });
  vi.stubGlobal(
    "MediaStream",
    class {
      constructor(readonly tracks: unknown[]) {}
    },
  );
  video = { srcObject: null, play: vi.fn(async () => {}) } as unknown as HTMLVideoElement;
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function open() {
  const peer = new ViewerPeer([{ urls: "turn:relay" }], video);
  return { peer, pc: FakeConnection.last };
}

async function offerOf(peer: ViewerPeer, pc: FakeConnection) {
  const offer = peer.createOffer();
  await vi.advanceTimersByTimeAsync(0);
  pc.gathered(HOST);
  pc.gatheringEnds();
  return offer;
}

test("asks for no waiting in the jitter buffer", () => {
  const { pc } = open();
  expect(pc.transceivers).toHaveLength(1);
  expect(pc.transceivers[0]!.receiver.jitterBufferTarget).toBe(0);
});

test("receives a single video and uses the given relays", () => {
  const { pc } = open();
  expect(pc.transceivers[0]!.kind).toBe("video");
  expect(pc.transceivers[0]!.init.direction).toBe("recvonly");
  expect(pc.config.iceServers).toEqual([{ urls: "turn:relay" }]);
});

test("each channel has its own guarantees", () => {
  const { pc } = open();
  expect(pc.channels.map((c) => c.label)).toEqual(["pointer", "input", "control"]);
  expect(pc.channel("pointer").init).toEqual({ ordered: false, maxRetransmits: 0 });
  for (const label of ["input", "control"]) {
    const init = pc.channel(label).init;
    expect(init?.ordered ?? true).toBe(true);
    expect(init?.maxRetransmits).toBeUndefined();
    expect(init?.maxPacketLifeTime).toBeUndefined();
  }
});

test("offers only H.264, with its retransmissions", async () => {
  const { peer, pc } = open();
  const sdp = await offerOf(peer, pc);
  const names = [...sdp.matchAll(/a=rtpmap:\d+ (\w+)/g)].map((m) => m[1]);
  expect(new Set(names)).toEqual(new Set(["H264", "rtx"]));
});

test("a browser without H.264 is a clear error", () => {
  vi.stubGlobal("RTCRtpReceiver", { getCapabilities: () => ({ codecs: [CODECS[0]], headerExtensions: [] }) });
  expect(() => open()).toThrow("H.264");
  expect(FakeConnection.last.closed).toBe(true);
});

test("the offer carries the candidates", async () => {
  const { peer, pc } = open();
  let done = false;
  const offer = peer.createOffer().finally(() => (done = true));
  await vi.advanceTimersByTimeAsync(100);
  expect(done).toBe(false);
  pc.gathered(HOST);
  pc.gatheringEnds();
  expect(await offer).toContain(HOST);
});

test("an unreachable relay does not hold the offer back more than 2 s", async () => {
  const { peer, pc } = open();
  let sdp = "";
  void peer.createOffer().then((s) => (sdp = s));
  await vi.advanceTimersByTimeAsync(0);
  pc.gathered(HOST);
  await vi.advanceTimersByTimeAsync(1999);
  expect(sdp).toBe("");
  await vi.advanceTimersByTimeAsync(1);
  expect(sdp).toContain(HOST);
});

test("closing while gathering rejects the offer", async () => {
  const { peer } = open();
  const failure = expect(peer.createOffer()).rejects.toThrow("closed");
  await vi.advanceTimersByTimeAsync(10);
  peer.close();
  await failure;
  expect(vi.getTimerCount()).toBe(0);
});

test("takes the answer", async () => {
  const { peer, pc } = open();
  await peer.acceptAnswer("v=0 answer");
  expect(pc.remoteDescription).toEqual({ type: "answer", sdp: "v=0 answer" });
});

test("sends on the channel asked for", () => {
  const { peer, pc } = open();
  for (const channel of pc.channels) channel.readyState = "open";
  const data = new Uint8Array([1, 2]);
  peer.send("input", data);
  expect(pc.channel("input").sent).toEqual([data]);
  expect(pc.channel("pointer").sent).toEqual([]);
});

test("sending on a channel that is not open does nothing", () => {
  const { peer, pc } = open();
  for (const state of ["connecting", "closing", "closed"]) {
    pc.channel("input").readyState = state;
    expect(() => peer.send("input", new Uint8Array([1]))).not.toThrow();
  }
  peer.close();
  expect(() => peer.send("pointer", new Uint8Array([1]))).not.toThrow();
  expect(pc.channel("input").sent).toEqual([]);
});

test("hands over control messages as bytes", () => {
  const { peer, pc } = open();
  const received: Uint8Array[] = [];
  peer.onControl = (data) => received.push(data);
  expect(pc.channel("control").binaryType).toBe("arraybuffer");
  pc.channel("control").dispatchEvent(new MessageEvent("message", { data: new Uint8Array([7, 8]).buffer }));
  // Not what the client PC sends, so it is not for the application.
  pc.channel("control").dispatchEvent(new MessageEvent("message", { data: "text" }));
  expect(received).toEqual([new Uint8Array([7, 8])]);
});

test("reports each state once", () => {
  const { peer, pc } = open();
  const states: string[] = [];
  peer.onState = (s) => states.push(s);
  for (const s of ["connecting", "connected", "disconnected", "failed", "closed"]) pc.becomes(s);
  expect(states).toEqual(["connecting", "connected", "lost"]);
});

test("a connection that comes back is connected again", () => {
  const { peer, pc } = open();
  const states: string[] = [];
  peer.onState = (s) => states.push(s);
  for (const s of ["connected", "disconnected", "connected"]) pc.becomes(s);
  expect(states).toEqual(["connected", "lost", "connected"]);
});

test("shows the received video", () => {
  const { pc } = open();
  const track = pc.transceivers[0]!.receiver.track;
  expect((video.srcObject as unknown as { tracks: unknown[] }).tracks).toEqual([track]);
  expect(video.muted).toBe(true);
  expect(video.play).toHaveBeenCalled();
});

test("reads the numbers of the path in use", async () => {
  const { peer, pc } = open();
  expect(await peer.stats()).toEqual({ rttMs: 0, fps: 0, relayed: false });
  pc.report = new Map<string, object>([
    ["T", { type: "transport", selectedCandidatePairId: "P2" }],
    ["P1", { type: "candidate-pair", currentRoundTripTime: 9, localCandidateId: "L1", remoteCandidateId: "R" }],
    ["P2", { type: "candidate-pair", currentRoundTripTime: 0.0405, localCandidateId: "L2", remoteCandidateId: "R" }],
    ["L1", { type: "local-candidate", candidateType: "host" }],
    ["L2", { type: "local-candidate", candidateType: "relay" }],
    ["R", { type: "remote-candidate", candidateType: "host" }],
    ["V", { type: "inbound-rtp", kind: "video", framesPerSecond: 58 }],
  ]);
  expect(await peer.stats()).toEqual({ rttMs: 40.5, fps: 58, relayed: true });
  (pc.report.get("L2") as { candidateType: string }).candidateType = "host";
  (pc.report.get("R") as { candidateType: string }).candidateType = "relay";
  expect((await peer.stats()).relayed).toBe(true);
});

test("closing releases everything and says nothing more", () => {
  const { peer, pc } = open();
  const called = vi.fn();
  peer.onState = called;
  peer.onControl = called;
  peer.close();
  peer.close();
  expect(pc.closed).toBe(true);
  expect(pc.channels.every((c) => c.readyState === "closed")).toBe(true);
  expect(pc.transceivers[0]!.receiver.track.stop).toHaveBeenCalled();
  expect(video.srcObject).toBeNull();
  pc.becomes("closed");
  pc.channel("control").dispatchEvent(new MessageEvent("message", { data: new ArrayBuffer(1) }));
  expect(called).not.toHaveBeenCalled();
});

// What the client PC writes: see `wire_format_is_tagged_camel_case_with_base64` in `nx-protocol`.
const POSITION = { type: "cursor", x: 1, y: 65535, visible: true, slot: 5, screenW: 1920 };
const SHAPE = { type: "cursorShape", slot: 63, w: 1, h: 2, hotX: 0, hotY: 1, rgba: "//////////8=" };

const decode = (message: unknown) => decodeCursor(new TextEncoder().encode(JSON.stringify(message)));

test("it understands what the client PC says of its cursor", () => {
  expect(decode(POSITION)).toEqual(POSITION);
  expect(decode(SHAPE)).toEqual({ ...SHAPE, rgba: new Uint8ClampedArray(8).fill(255) });
  const largest = { ...SHAPE, w: 48, h: 48, hotX: 47, hotY: 47, rgba: btoa("\x07".repeat(48 * 48 * 4)) };
  expect(decode(largest)).toMatchObject({ w: 48, h: 48 });
});

test("a message about something else is not one of the cursor", () => {
  for (const message of [{ type: "stats", fps: 60 }, { type: "end", slot: 5 }, null, 5, "cursor", []]) {
    expect(decode(message)).toBeNull();
  }
});

test("a cursor that is not as it should is rejected", () => {
  const bad = (field: string) => [undefined, null, "1", -1, 0.5, 1e9, [1], ...(field === "visible" ? [1] : [true])];
  for (const message of [POSITION, SHAPE]) {
    for (const field of Object.keys(message)) {
      for (const value of bad(field)) {
        expect(decode({ ...message, [field]: value }), `${field}: ${String(value)}`).toBeNull();
      }
    }
  }
  for (const change of [
    { ...POSITION, slot: CURSOR_SLOTS },
    { ...POSITION, x: 65536 },
    { ...POSITION, screenW: 0 },
    { ...POSITION, screenW: 65536 },
    { ...SHAPE, slot: CURSOR_SLOTS },
    // The hot spot is out of it, and it has no pixels.
    { ...SHAPE, hotX: 1 },
    { ...SHAPE, hotY: 2 },
    { ...SHAPE, w: 0, rgba: "" },
    { ...SHAPE, h: 0, hotY: 0, rgba: "" },
    // Its pixels are not as many as they should, or are not base64.
    { ...SHAPE, w: 2 },
    { ...SHAPE, rgba: "////////" },
    { ...SHAPE, rgba: "///////////////" },
    { ...SHAPE, rgba: "not base64!" },
    { ...SHAPE, w: 49, h: 1, hotY: 0, rgba: btoa("\x07".repeat(49 * 4)) },
    { ...SHAPE, w: 1, h: 49, rgba: btoa("\x07".repeat(49 * 4)) },
  ]) {
    expect(decode(change), JSON.stringify(change).slice(0, 90)).toBeNull();
  }
});

test("a message larger than the channel allows is not even read", () => {
  const long = JSON.stringify(POSITION) + " ".repeat(16 * 1024);
  expect(decodeCursor(new TextEncoder().encode(long))).toBeNull();
  expect(decodeCursor(new TextEncoder().encode(long.slice(0, 16 * 1024)))).toEqual(POSITION);
  expect(decodeCursor(new Uint8Array([0xff, 0xfe]))).toBeNull();
});

test("closing while the browser prepares the offer ends the wait", async () => {
  const { peer, pc } = open();
  pc.setLocalDescription = () => new Promise(() => {});
  const offer = peer.createOffer();
  peer.close();
  await expect(offer).rejects.toThrow("closed");
});

test("says that the image is not shown, unless it was taken away", async () => {
  for (const [name, said] of [["NotSupportedError", true], ["AbortError", false]] as const) {
    video.play = vi.fn(async () => Promise.reject(new DOMException("", name)));
    const { peer } = open();
    const failed = vi.fn();
    peer.onImageFailed = failed;
    await vi.advanceTimersByTimeAsync(0);
    expect(failed.mock.calls.length > 0, name).toBe(said);
  }
});

test("the last message has time to arrive, but not for ever", async () => {
  for (const arrives of [true, false]) {
    const { peer, pc } = open();
    const control = pc.channel("control");
    control.readyState = "open";
    const goodbye = peer.sayGoodbye(new Uint8Array([1]), 500);
    expect(control.sent).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(499);
    expect(pc.closed).toBe(false);
    if (arrives) control.dispatchEvent(new Event("close"));
    else await vi.advanceTimersByTimeAsync(1);
    await goodbye;
    expect(pc.closed).toBe(true);
  }
});
