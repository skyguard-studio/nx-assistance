// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Rust } from "./rust";
import type { Event } from "./state";
import { ViewerPeer } from "./viewer/peer";
import { Visit } from "./visit";

/** What a visit needs of the connection. The rest is the real code. */
class FakePeer {
  static last: FakePeer;
  onControl: (data: Uint8Array) => void = () => {};
  onState: (state: string) => void = () => {};
  onImageFailed: () => void = () => {};
  sent: [string, unknown][] = [];
  createOffer = vi.fn(async () => "the offer");
  acceptAnswer = vi.fn(async (_sdp: string) => {});
  stats = vi.fn(async () => ({ rttMs: 1, fps: 30, relayed: false }));
  close = vi.fn();
  sayGoodbye = vi.fn(async (data: Uint8Array) => this.send("control", data));
  constructor(readonly ice: unknown) {
    FakePeer.last = this;
  }
  send(channel: string, data: Uint8Array) {
    this.sent.push([channel, JSON.parse(new TextDecoder().decode(data))]);
  }
}
vi.mock("./viewer/peer", async (original) => ({
  ...(await original<object>()),
  ViewerPeer: vi.fn(function (ice: unknown) {
    return new FakePeer(ice);
  }),
}));

const ice = [{ urls: ["turns:relay"] }];
let events: Event[];
let rust: { [K in keyof Rust]: ReturnType<typeof vi.fn> };
let visit: Visit;

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  events = [];
  rust = {
    watch: vi.fn(),
    hasKey: vi.fn(),
    setKey: vi.fn(),
    connect: vi.fn(async () => ice),
    sendOffer: vi.fn(async () => ({ sdp: "the answer", control: true })),
    connected: vi.fn(),
    lost: vi.fn(),
    imageFocus: vi.fn(),
    finish: vi.fn(),
    closed: vi.fn(),
  };
  visit = new Visit(rust as unknown as Rust, (event) => {
    events.push(event);
    // As the page does: it is not moved when it comes back.
    if (event.type === "connected" && !visit.screen.isConnected) {
      document.body.replaceChildren(visit.screen);
    }
  });
});
afterEach(() => vi.useRealTimers());

const said = () => events.map((event) => event.type);
const ended = () => events.filter((event) => event.type === "ended");
const control = (message: object) =>
  FakePeer.last.onControl(new TextEncoder().encode(JSON.stringify(message)));

async function connected() {
  await visit.start("4821 9035 1167");
  FakePeer.last.onState("connected");
  return FakePeer.last;
}

it("goes from the code to the image", async () => {
  const peer = await connected();
  expect(rust.connect).toHaveBeenCalledExactlyOnceWith("4821 9035 1167");
  expect(peer.ice).toBe(ice);
  expect(rust.sendOffer).toHaveBeenCalledExactlyOnceWith("the offer");
  expect(peer.acceptAnswer).toHaveBeenCalledExactlyOnceWith("the answer");
  expect(said()).toEqual(["codeSent", "joined", "accepted", "connected"]);
  expect(rust.connected).toHaveBeenCalledOnce();
  expect(document.activeElement).toBe(visit.screen);
  await vi.advanceTimersByTimeAsync(1000);
  expect(events.at(-1)).toEqual({
    type: "figures",
    figures: { rttMs: 1, fps: 30, relayed: false },
  });
  // None of what is told has the code or an SDP.
  expect(JSON.stringify(events)).not.toMatch(/4821|answer|offer/);
});

it("ends with the reason that Rust gives, and makes no connection", async () => {
  rust.connect.mockRejectedValue("busy");
  await visit.start("4821 9035 1167");
  expect(ended()).toEqual([{ type: "ended", reason: "busy" }]);
  expect(ViewerPeer).not.toHaveBeenCalled();
});

it("ends if the client's PC does not accept", async () => {
  rust.sendOffer.mockRejectedValue("rejected");
  await visit.start("4821 9035 1167");
  expect(ended()).toEqual([{ type: "ended", reason: "rejected" }]);
  expect(FakePeer.last.acceptAnswer).not.toHaveBeenCalled();
  expect(FakePeer.last.close).toHaveBeenCalled();
});

it("says when the image has the focus, once there is somebody to hear it", async () => {
  await connected();
  expect(rust.imageFocus.mock.calls).toEqual([[true]]);
  expect(rust.imageFocus.mock.invocationCallOrder[0]).toBeGreaterThan(
    rust.connected.mock.invocationCallOrder[0]!,
  );
  visit.screen.blur();
  expect(rust.imageFocus).toHaveBeenLastCalledWith(false);
});

it("gives up if there is no connection in 30 s", async () => {
  await visit.start("4821 9035 1167");
  await vi.advanceTimersByTimeAsync(29_999);
  expect(ended()).toEqual([]);
  await vi.advanceTimersByTimeAsync(1);
  expect(ended()).toEqual([{ type: "ended", reason: "connectionLost" }]);
  expect(rust.finish.mock.calls).toEqual([[{ lost: true }]]);
  // Once there is one, it has no such limit.
  visit = new Visit(rust as unknown as Rust, (event) => events.push(event));
  await connected();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(ended()).toHaveLength(1);
});

it("ends once, whoever does it, and then nothing more is heard", async () => {
  const peer = await connected();
  control({ type: "end", reason: "clientFinished" });
  peer.onState("lost");
  visit.end("security");
  await visit.finish();
  expect(ended()).toEqual([{ type: "ended", reason: "clientFinished" }]);
  expect(peer.close).toHaveBeenCalledOnce();
  expect(rust.finish).toHaveBeenCalled();
  const before = events.length;
  control({ type: "screenProtected", protected: true });
  await vi.advanceTimersByTimeAsync(5000);
  expect(events).toHaveLength(before);
});

it("leaves the client's PC whatever fails on the way", async () => {
  const peer = await connected();
  peer.close.mockImplementation(() => {
    throw new Error("of the browser");
  });
  expect(() => visit.end("connectionLost")).toThrow();
  expect(rust.finish).toHaveBeenCalledOnce();
});

it("lets go of everything and says goodbye when the technician finishes", async () => {
  const peer = await connected();
  visit.key({ scancode: 30, extended: false, down: true, repeat: false });
  await Promise.all([visit.finish(), visit.finish()]);
  expect(peer.sent).toEqual([
    ["input", { type: "key", scancode: 30, extended: false, down: true }],
    ["input", { type: "releaseAll" }],
    ["control", { type: "end", reason: "technicianFinished" }],
  ]);
  expect(ended()).toEqual([{ type: "ended", reason: "cancelled" }]);
  expect(rust.finish.mock.calls).toEqual([[{ lost: false }]]);
});

it("can be left at any moment, and what comes late does nothing", async () => {
  let give!: (value: unknown) => void;
  const later = () => new Promise((resolve) => (give = resolve));
  // While the server answers.
  rust.connect.mockImplementationOnce(later);
  let going = visit.start("4821 9035 1167");
  await visit.finish();
  expect(ended()).toEqual([{ type: "ended", reason: "cancelled" }]);
  give(ice);
  await going;
  expect(ViewerPeer).not.toHaveBeenCalled();

  // While the person decides.
  visit = new Visit(rust as unknown as Rust, (event) => events.push(event));
  rust.sendOffer.mockImplementationOnce(later);
  going = visit.start("4821 9035 1167");
  await vi.advanceTimersByTimeAsync(0);
  await visit.finish();
  give({ sdp: "the answer", control: true });
  await going;
  expect(FakePeer.last.acceptAnswer).not.toHaveBeenCalled();
  expect(ended()).toHaveLength(2);
});

/** All the connections that the visit has made. */
const peers = () => vi.mocked(ViewerPeer).mock.results.map((made) => made.value as FakePeer);

it("comes back after a cut, with everything new and without asking", async () => {
  const old = await connected();
  visit.key({ scancode: 30, extended: false, down: true, repeat: false });
  events.length = 0;
  old.onState("lost");
  // What the technician does is for this PC again, before anything else.
  expect(rust.lost).toHaveBeenCalledOnce();
  expect(old.close).toHaveBeenCalledOnce();
  expect(rust.lost.mock.invocationCallOrder[0]).toBeLessThan(old.close.mock.invocationCallOrder[0]!);
  expect(old.sent.at(-1)).toEqual(["input", { type: "releaseAll" }]);
  await vi.advanceTimersByTimeAsync(0);
  expect(said()).toEqual(["reconnecting"]);
  const now = FakePeer.last;
  expect(now).not.toBe(old);
  expect(now.ice).toBe(ice);
  expect(rust.connect).toHaveBeenCalledOnce();
  expect(now.acceptAnswer).toHaveBeenCalledExactlyOnceWith("the answer");

  now.onState("connected");
  expect(events.at(-1)).toEqual({ type: "connected", control: true });
  expect(rust.connected).toHaveBeenCalledTimes(2);
  // The image has had the focus all along, so nothing else would say it.
  expect(rust.imageFocus.mock.calls).toEqual([[true], [true]]);
  visit.key({ scancode: 31, extended: false, down: true, repeat: false });
  expect(now.sent).toEqual([["input", { type: "key", scancode: 31, extended: false, down: true }]]);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(ended()).toEqual([]);
  // Whoever hears of the focus is there only once.
  visit.screen.blur();
  expect(rust.imageFocus).toHaveBeenCalledTimes(3);

  // As many times as it takes.
  now.onState("lost");
  expect(rust.lost).toHaveBeenCalledTimes(2);
});

it("tries again every 8 s, and gives up at 30", async () => {
  (await connected()).onState("lost");
  await vi.advanceTimersByTimeAsync(7999);
  expect(peers()).toHaveLength(2);
  await vi.advanceTimersByTimeAsync(1);
  expect(peers()).toHaveLength(3);
  expect(peers()[1]!.close).toHaveBeenCalledOnce();
  // One that fails by itself waits for its turn too.
  FakePeer.last.onState("lost");
  expect(peers()).toHaveLength(3);
  await vi.advanceTimersByTimeAsync(21_999);
  expect(peers()).toHaveLength(5);
  expect(ended()).toEqual([]);
  await vi.advanceTimersByTimeAsync(1);
  expect(ended()).toEqual([{ type: "ended", reason: "connectionLost" }]);
  expect(rust.finish.mock.calls).toEqual([[{ lost: true }]]);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(peers()).toHaveLength(5);
  expect(peers().every((peer) => peer.close.mock.calls.length === 1)).toBe(true);
});

it("ignores what comes for an attempt that it has given up", async () => {
  let give!: (value: unknown) => void;
  (await connected()).onState("lost");
  rust.sendOffer.mockImplementationOnce(() => new Promise((resolve) => (give = resolve)));
  const old = FakePeer.last;
  await vi.advanceTimersByTimeAsync(8000);
  give({ sdp: "an old answer", control: true });
  await vi.advanceTimersByTimeAsync(0);
  expect(old.acceptAnswer).not.toHaveBeenCalled();
  expect(ended()).toEqual([]);
});

it("ends while it comes back, if Rust says why", async () => {
  (await connected()).onState("lost");
  rust.sendOffer.mockRejectedValueOnce("clientFinished");
  await vi.advanceTimersByTimeAsync(0);
  expect(ended()).toEqual([{ type: "ended", reason: "clientFinished" }]);
});

it("does not come back once the technician is leaving", async () => {
  const peer = await connected();
  peer.sayGoodbye.mockImplementation(() => new Promise(() => {}));
  void visit.finish();
  // The client's PC may close it before the goodbye is over.
  peer.onState("lost");
  expect(ended()).toEqual([{ type: "ended", reason: "cancelled" }]);
  expect(peers()).toHaveLength(1);
});

it("can be left while it comes back", async () => {
  (await connected()).onState("lost");
  await vi.advanceTimersByTimeAsync(0);
  await visit.finish();
  expect(ended()).toEqual([{ type: "ended", reason: "cancelled" }]);
  expect(rust.finish.mock.calls).toEqual([[{ lost: false }]]);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(peers()).toHaveLength(2);
});

it("tells what the client's PC says of its screen", async () => {
  await connected();
  events.length = 0;
  control({ type: "screenProtected", protected: true });
  control({ type: "inputRefused", refused: true });
  FakePeer.last.onImageFailed();
  expect(events).toEqual([
    { type: "notice", notice: "screenProtected", on: true },
    { type: "notice", notice: "inputRefused", on: true },
    { type: "notice", notice: "imageFailed", on: true },
  ]);
});
