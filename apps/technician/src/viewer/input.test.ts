import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { ViewerInput, toRemote, toScancode } from "./input";
import type { ViewerPeer } from "./peer";

function rect(left: number, top: number, width: number, height: number): DOMRect {
  const [x, y] = [left, top];
  return { left, top, width, height, x, y, right: left + width, bottom: top + height, toJSON: () => ({}) };
}

const at = (clientX: number, clientY: number) => ({ clientX, clientY });

describe("toRemote", () => {
  const video = rect(100, 50, 960, 540);

  test("the centre is the centre", () => {
    const { x, y } = toRemote(at(580, 320), video, 1920, 1080)!;
    expect(Math.abs(x - 32768)).toBeLessThanOrEqual(1);
    expect(Math.abs(y - 32768)).toBeLessThanOrEqual(1);
  });

  test("the corners are 0 and 65535", () => {
    expect(toRemote(at(100, 50), video, 1920, 1080)).toEqual({ x: 0, y: 0 });
    expect(toRemote(at(1060, 590), video, 1920, 1080)).toEqual({ x: 65535, y: 65535 });
  });

  test("the black bands are nowhere", () => {
    // 960 x 540 in the middle of a square, and of something very wide.
    const tall = rect(0, 0, 960, 960);
    for (const y of [0, 209, 751, 960]) expect(toRemote(at(480, y), tall, 1920, 1080)).toBeNull();
    expect(toRemote(at(0, 210), tall, 1920, 1080)).toEqual({ x: 0, y: 0 });
    expect(toRemote(at(960, 750), tall, 1920, 1080)).toEqual({ x: 65535, y: 65535 });
    const wide = rect(0, 0, 2000, 540);
    for (const x of [0, 519, 1481, 2000]) expect(toRemote(at(x, 270), wide, 1920, 1080)).toBeNull();
    expect(toRemote(at(520, 0), wide, 1920, 1080)).toEqual({ x: 0, y: 0 });
  });

  test("outside of the video, or without an image, is nowhere", () => {
    for (const [x, y] of [[99, 300], [1061, 300], [500, 49], [500, 591]] as const) {
      expect(toRemote(at(x, y), video, 1920, 1080)).toBeNull();
    }
    expect(toRemote(at(500, 300), video, 0, 0)).toBeNull();
    expect(toRemote(at(0, 0), rect(0, 0, 0, 0), 1920, 1080)).toBeNull();
  });
});

describe("toScancode", () => {
  test.each([
    // The ñ of a Spanish keyboard.
    ["Semicolon", 0x27, false],
    ["ArrowUp", 0x48, true],
    ["Numpad8", 0x48, false],
    ["Enter", 0x1c, false],
    ["NumpadEnter", 0x1c, true],
    ["ControlRight", 0x1d, true],
    ["AltRight", 0x38, true],
    ["ShiftRight", 0x36, false],
    ["IntlBackslash", 0x56, false],
    ["NumpadDivide", 0x35, true],
    ["NumpadMultiply", 0x37, false],
    // The last one of each group.
    ["Equal", 0x0d, false],
    ["BracketRight", 0x1b, false],
    ["Backquote", 0x29, false],
    ["F10", 0x44, false],
    ["Numpad6", 0x4d, false],
    ["NumpadDecimal", 0x53, false],
    ["F12", 0x58, false],
    ["PageUp", 0x49, true],
    ["ArrowLeft", 0x4b, true],
    ["ArrowRight", 0x4d, true],
    ["Delete", 0x53, true],
    ["ContextMenu", 0x5d, true],
    // As Windows says them, although one has a prefix and the other has not.
    ["PrintScreen", 0x37, true],
    ["Pause", 0x45, false],
    ["NumLock", 0x45, true],
  ])("%s", (code, scancode, extended) => {
    expect(toScancode(code)).toEqual({ scancode, extended });
  });

  test("an unknown one is nothing", () => {
    for (const code of ["", "Unidentified", "BrowserBack", "toString", "__proto__"]) {
      expect(toScancode(code)).toBeNull();
    }
  });

  test("covers a keyboard of 105 keys, each with its own code", () => {
    const range = (prefix: string, names: string) => names.split(" ").map((name) => prefix + name);
    const keys = [
      ...range("Key", "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z"),
      ...range("Digit", "0 1 2 3 4 5 6 7 8 9"),
      ...range("F", "1 2 3 4 5 6 7 8 9 10 11 12"),
      ...range("Numpad", "0 1 2 3 4 5 6 7 8 9 Decimal Enter Add Subtract Multiply Divide"),
      ...range("", "Escape Backquote Minus Equal Backspace Tab BracketLeft BracketRight Backslash Enter"),
      ...range("", "CapsLock Semicolon Quote ShiftLeft IntlBackslash Comma Period Slash ShiftRight"),
      ...range("", "ControlLeft MetaLeft AltLeft Space AltRight MetaRight ContextMenu ControlRight"),
      ...range("", "PrintScreen ScrollLock Pause Insert Home PageUp Delete End PageDown NumLock"),
      ...range("Arrow", "Up Down Left Right"),
    ];
    expect(keys).toHaveLength(105);
    const codes = [...keys, "IntlRo", "IntlYen"].map((key) => {
      const { scancode, extended } = toScancode(key)!;
      expect(scancode).toBeGreaterThan(0);
      expect(scancode).toBeLessThan(0x80);
      return `${scancode} ${extended}`;
    });
    expect(new Set(codes).size).toBe(107);
  });
});

class FakeVideo extends EventTarget {
  tabIndex = -1;
  videoWidth = 1920;
  videoHeight = 1080;
  box = rect(100, 50, 960, 540);
  captured: number[] = [];
  getBoundingClientRect() {
    return this.box;
  }
  focus() {
    page.activeElement = this;
  }
  setPointerCapture(id: number) {
    this.captured.push(id);
  }
}

class FakePage extends EventTarget {
  activeElement: unknown = null;
  hidden = false;
  focused = true;
  hasFocus() {
    return this.focused;
  }
}

type Sent = [channel: string, event: Record<string, unknown>];

let page: FakePage;
let video: FakeVideo;
let sent: Sent[];

beforeEach(() => {
  vi.useFakeTimers();
  page = new FakePage();
  video = new FakeVideo();
  sent = [];
  vi.stubGlobal("document", page);
  vi.stubGlobal("window", new EventTarget());
  vi.stubGlobal("devicePixelRatio", 1);
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** One that has the focus. */
function listen(control = true) {
  const send: ViewerPeer["send"] = (channel, data) => {
    sent.push([channel, JSON.parse(new TextDecoder().decode(data))]);
  };
  const input = new ViewerInput({ send }, video as unknown as HTMLVideoElement, { control });
  video.focus();
  return input;
}

/** What has been sent since the last time. */
function news(): Sent[] {
  return sent.splice(0);
}

/** `false` if the browser must do nothing with it. */
function fire(target: EventTarget, type: string, props: object = {}): boolean {
  return target.dispatchEvent(Object.assign(new Event(type, { cancelable: true }), props));
}

const BITS = [1, 4, 2, 8, 16];
let held = 0;

beforeEach(() => {
  held = 0;
});

/** As a browser does: only the first button that goes down and the last one that
 * is lifted have an event of their own. */
function press(button: number, x: number, y: number) {
  const type = held === 0 ? "pointerdown" : "pointermove";
  held |= BITS[button]!;
  fire(video, type, { ...at(x, y), button, buttons: held, pointerId: 7 });
}

function lift(button: number, x: number, y: number) {
  held &= ~BITS[button]!;
  const type = held === 0 ? "pointerup" : "pointermove";
  fire(video, type, { ...at(x, y), button, buttons: held, pointerId: 7 });
}

function move(x: number, y: number, type = "pointerrawupdate") {
  fire(video, type, { ...at(x, y), button: -1, buttons: held, pointerId: 7 });
}

function key(type: "keydown" | "keyup", code: string, props: object = {}) {
  return fire(video, type, { code, key: "", repeat: false, ...props });
}

const moved = (x: number, y: number) => ({ type: "mouseMove", x, y });
const button = (button: number, down: boolean) => ({ type: "mouseButton", button, down });
const keyed = (scancode: number, down: boolean, extended = false) => ({ type: "key", scancode, extended, down });
const RELEASE: Sent = ["input", { type: "releaseAll" }];
const TOP_LEFT = [100, 50] as const;
/** The last pixel. */
const BOTTOM_RIGHT = [1059, 589] as const;

describe("the mouse", () => {
  test("a click goes after its position, on the same channel", () => {
    listen();
    press(0, ...TOP_LEFT);
    lift(0, ...BOTTOM_RIGHT);
    expect(news()).toEqual([
      ["input", moved(0, 0)],
      ["input", button(0, true)],
      ["input", moved(65535, 65535)],
      ["input", button(0, false)],
    ]);
  });

  test("each pixel of the pointer is one of the image if it is as large", () => {
    vi.stubGlobal("devicePixelRatio", 2);
    listen();
    // 1920 x 1080 real pixels.
    for (const pixel of [0, 1, 959, 960, 1918, 1919]) {
      press(0, 100 + pixel / 2, 50);
      lift(0, 100 + pixel / 2, 50);
      const [, { x }] = news()[0]!;
      // As the client's PC reads it.
      expect(Math.round(((x as number) * 1919) / 65535)).toBe(pixel);
    }
  });

  test("an image that begins in the middle of a pixel has edges too", () => {
    // From 210.25 to 750.25.
    video.box = rect(0, 0, 960, 960.5);
    listen();
    for (const y of [209, 210, 750, 751]) {
      press(0, 480, y);
      lift(0, 480, y);
    }
    const positions = news().filter(([, event]) => event.type === "mouseMove");
    expect(positions.map(([, { y }]) => y)).toEqual([0, 0, 65535, 65535]);
  });

  test("several buttons at once", () => {
    listen();
    for (const n of [0, 2, 1, 3, 4]) press(n, ...TOP_LEFT);
    for (const n of [2, 0, 4, 3, 1]) lift(n, ...TOP_LEFT);
    const buttons = news().filter(([, event]) => event.type === "mouseButton");
    const order = [
      ...[0, 2, 1, 3, 4].map((n) => button(n, true)),
      ...[2, 0, 4, 3, 1].map((n) => button(n, false)),
    ];
    expect(buttons.map(([, event]) => event)).toEqual(order);
  });

  test("a press on the black bands is not for the other PC", () => {
    video.box = rect(0, 0, 960, 960);
    listen();
    press(0, 480, 10);
    move(480, 480);
    lift(0, 480, 480);
    expect(news().filter(([, event]) => event.type !== "mouseMove")).toEqual([]);
  });

  test("a press that ends outside of the image is lifted at its edge", () => {
    listen();
    press(0, 580, 320);
    expect(video.captured).toEqual([7]);
    news();
    move(5000, 320);
    lift(0, -40, 9000);
    const [dragged, position, up] = news();
    expect(dragged![1].x).toBe(65535);
    expect(position).toEqual(["input", moved(0, 65535)]);
    expect(up).toEqual(["input", button(0, false)]);
    // It ended, so out there is nowhere again.
    vi.advanceTimersByTime(100);
    move(-40, 9000);
    expect(news()).toEqual([]);
  });

  test("a button is lifted even if there is no image at that moment", () => {
    const hidden = { box: rect(0, 0, 0, 0) };
    for (const nothing of [hidden, { videoWidth: 0, videoHeight: 0 }]) {
      video = new FakeVideo();
      listen();
      press(2, ...TOP_LEFT);
      news();
      Object.assign(video, nothing);
      // There is no place for a press.
      press(0, 480, 320);
      expect(news()).toEqual([]);
      lift(0, 480, 320);
      lift(2, 480, 320);
      expect(news()).toEqual([["input", button(2, false)]]);
    }
  });

  test("a click gives the focus to the viewer", () => {
    listen();
    page.activeElement = null;
    press(0, ...TOP_LEFT);
    expect(page.activeElement).toBe(video);
    expect(video.tabIndex).toBe(0);
    expect(news()).toHaveLength(2);
  });

  test("a press goes on even if the window does not know yet that it has the focus", () => {
    listen();
    page.focused = false;
    press(0, ...TOP_LEFT);
    move(...BOTTOM_RIGHT);
    expect(news().at(-1)).toEqual(["pointer", moved(65535, 65535)]);
  });

  test("the wheel turns the other way, in the units of Windows", () => {
    listen();
    const [x, y] = TOP_LEFT;
    const wheel = { deltaMode: 0, ...at(x, y) };
    expect(fire(video, "wheel", { ...wheel, deltaX: 0, deltaY: 100, wheelDeltaX: 0, wheelDeltaY: -120 })).toBe(false);
    fire(video, "wheel", { ...wheel, deltaX: 100, deltaY: 0, wheelDeltaX: -120, wheelDeltaY: 0 });
    fire(video, "wheel", { ...wheel, deltaX: 0, deltaY: -1e9, wheelDeltaX: 0, wheelDeltaY: 1.2e9 });
    fire(video, "wheel", { ...wheel, deltaX: 0, deltaY: 1e9, wheelDeltaX: 0, wheelDeltaY: -1.2e9 });
    // Something too small to be told.
    fire(video, "wheel", { ...wheel, deltaX: 0, deltaY: 0, wheelDeltaX: 0, wheelDeltaY: 0 });
    expect(news()).toEqual([
      ["input", moved(0, 0)],
      ["input", { type: "wheel", dx: 0, dy: -120 }],
      ["input", moved(0, 0)],
      ["input", { type: "wheel", dx: 120, dy: 0 }],
      ["input", moved(0, 0)],
      ["input", { type: "wheel", dx: 0, dy: 32767 }],
      ["input", moved(0, 0)],
      ["input", { type: "wheel", dx: 0, dy: -32768 }],
    ]);
    fire(video, "wheel", { ...wheel, ...at(0, 0), deltaX: 0, deltaY: 100, wheelDeltaX: 0, wheelDeltaY: -120 });
    expect(news()).toEqual([]);
  });
});

describe("movements", () => {
  test("the first one leaves at once and the last one always does", () => {
    listen();
    move(100, 50);
    expect(news()).toEqual([["pointer", moved(0, 0)]]);
    for (let x = 101; x < 1060; x++) move(x, 50);
    expect(news()).toEqual([]);
    vi.advanceTimersByTime(8);
    expect(news()).toEqual([["pointer", moved(65535, 0)]]);
    vi.advanceTimersByTime(1000);
    expect(news()).toEqual([]);
  });

  test("there are at most 125 per second", () => {
    listen();
    for (let ms = 0; ms < 1000; ms++) {
      move(100 + (ms % 900), 50);
      vi.advanceTimersByTime(1);
    }
    const count = news().length;
    expect(count).toBeGreaterThan(110);
    expect(count).toBeLessThanOrEqual(126);
  });

  test("the one that the browser repeats at each frame is not sent again", () => {
    listen();
    move(500, 300);
    vi.advanceTimersByTime(16);
    move(500, 300, "pointermove");
    vi.advanceTimersByTime(16);
    expect(news()).toHaveLength(1);
  });

  test("none that is waiting leaves after a click", () => {
    listen();
    move(200, 200);
    move(300, 300);
    press(0, ...TOP_LEFT);
    vi.advanceTimersByTime(100);
    expect(news().map(([channel]) => channel)).toEqual(["pointer", "input", "input"]);
  });
});

describe("the keyboard", () => {
  test("sends physical keys, and the browser does nothing with them", () => {
    listen();
    for (const code of ["F5", "KeyW", "AltLeft", "ArrowLeft", "Tab"]) {
      expect(key("keydown", code)).toBe(false);
      expect(key("keyup", code)).toBe(false);
    }
    expect(news().slice(0, 2)).toEqual([
      ["input", keyed(0x3f, true)],
      ["input", keyed(0x3f, false)],
    ]);
    // What is not sent is for the browser.
    expect(key("keydown", "AudioVolumeUp")).toBe(true);
    expect(sent.some(([, event]) => event.scancode === undefined)).toBe(false);
  });

  test("a key that is held repeats", () => {
    listen();
    key("keydown", "KeyA");
    key("keydown", "KeyA", { repeat: true });
    key("keyup", "KeyA");
    expect(news().map(([, event]) => event.down)).toEqual([true, true, false]);
  });

  test("a key that was down when all was lifted is not down until it is pressed again", () => {
    listen();
    key("keydown", "KeyA");
    fire(window, "blur");
    news();
    key("keydown", "KeyA", { repeat: true });
    key("keyup", "KeyA");
    expect(news()).toEqual([]);
    key("keydown", "KeyA");
    expect(news()).toEqual([["input", keyed(0x1e, true)]]);
  });

  test("the two keys with the same code are not the same one", () => {
    listen();
    key("keydown", "ControlLeft");
    key("keyup", "ControlRight");
    expect(news()).toEqual([["input", keyed(0x1d, true)]]);
  });

  /** Windows keeps the press for itself. */
  test("PrintScreen is only heard when it is lifted", () => {
    listen();
    key("keyup", "PrintScreen");
    expect(news()).toEqual([
      ["input", keyed(0x37, true, true)],
      ["input", keyed(0x37, false, true)],
    ]);
  });

  /** For a client whose layout has no AltGr, it would be another combination. */
  test("the Ctrl that Windows makes up for AltGr is not left down", () => {
    listen();
    key("keydown", "ControlLeft", { key: "Control" });
    key("keydown", "AltRight", { key: "AltGraph" });
    key("keydown", "ControlLeft", { key: "Control", repeat: true });
    key("keydown", "AltRight", { key: "AltGraph", repeat: true });
    key("keydown", "KeyQ", { key: "@" });
    key("keyup", "ControlLeft", { key: "Control" });
    key("keyup", "AltRight", { key: "AltGraph" });
    expect(news().map(([, event]) => event)).toEqual([
      keyed(0x1d, true),
      keyed(0x1d, false),
      keyed(0x38, true, true),
      keyed(0x38, true, true),
      keyed(0x10, true),
      keyed(0x38, false, true),
    ]);
  });

  test("a key that did not come from the browser goes the same way", () => {
    const input = listen();
    const win = { scancode: 0x5b, extended: true };
    input.key({ ...win, down: true, repeat: false });
    input.key({ ...win, down: true, repeat: true });
    expect(news()).toHaveLength(2);
    fire(window, "blur");
    news();
    input.key({ ...win, down: true, repeat: true });
    input.key({ ...win, down: false, repeat: false });
    expect(news()).toEqual([]);
    // It may have left the hook before the focus was lost.
    page.focused = false;
    input.key({ ...win, down: true, repeat: false });
    expect(news()).toEqual([]);
    page.focused = true;
    // A hook calls this one extended, and the browser does not.
    input.key({ scancode: 0x36, extended: true, down: true, repeat: false });
    key("keyup", "ShiftRight");
    // Those that no keyboard has. The last one is how a hook hears AltGr's Ctrl.
    for (const scancode of [0, 0x80, 0x21d]) {
      input.key({ scancode, extended: false, down: true, repeat: false });
    }
    expect(news().map(([, event]) => event)).toEqual([keyed(0x36, true), keyed(0x36, false)]);
  });
});

describe("letting go", () => {
  test("losing the focus of the window lifts everything", () => {
    listen();
    key("keydown", "KeyA");
    news();
    fire(window, "blur");
    expect(news()).toEqual([RELEASE]);
  });

  test("so does losing it to something else in the page", () => {
    listen();
    fire(video, "blur");
    expect(news()).toEqual([RELEASE]);
  });

  test("so does being hidden, and not being shown", () => {
    listen();
    page.hidden = true;
    fire(page, "visibilitychange");
    expect(news()).toEqual([RELEASE]);
    page.hidden = false;
    fire(page, "visibilitychange");
    expect(news()).toEqual([]);
  });

  test("so does a pointer that the browser takes away", () => {
    listen();
    press(0, ...TOP_LEFT);
    news();
    fire(video, "pointercancel");
    expect(news()).toEqual([RELEASE]);
  });

  test("a button that was down then does not come back", () => {
    listen();
    press(0, ...TOP_LEFT);
    move(300, 300);
    // This one waits for its turn.
    move(301, 301);
    fire(window, "blur");
    news();
    vi.advanceTimersByTime(100);
    expect(news()).toEqual([]);
    move(400, 400);
    vi.advanceTimersByTime(100);
    lift(0, 400, 400);
    expect(news().map(([, event]) => event.type)).toEqual(["mouseMove"]);
  });

  test("stopping lifts everything and hears nothing else", () => {
    const input = listen();
    key("keydown", "KeyA");
    move(300, 300);
    move(301, 301);
    news();
    input.stop();
    expect(news()).toEqual([RELEASE]);
    vi.advanceTimersByTime(100);
    everything();
    input.key({ scancode: 0x1e, extended: false, down: true, repeat: false });
    input.stop();
    expect(news()).toEqual([]);
  });
});

/** One of each. */
function everything(): boolean[] {
  press(0, 300, 300);
  move(400, 400);
  lift(0, 400, 400);
  const wheel = { ...at(300, 300), deltaX: 0, deltaY: 100, wheelDeltaX: 0, wheelDeltaY: -120 };
  return [
    fire(video, "wheel", wheel),
    key("keydown", "KeyA"),
    key("keyup", "KeyA"),
    fire(video, "contextmenu"),
    fire(video, "mousedown"),
    fire(video, "blur"),
    fire(window, "blur"),
  ];
}

test("without the permission to control it does not listen", () => {
  const input = listen(false);
  expect(everything()).not.toContain(false);
  input.key({ scancode: 0x1e, extended: false, down: true, repeat: false });
  input.stop();
  expect(news()).toEqual([]);
});

test("without the focus nothing is captured", () => {
  listen();
  const wheel = { ...at(300, 300), deltaX: 0, deltaY: 100, wheelDeltaX: 0, wheelDeltaY: -120 };
  const lost = [() => (page.activeElement = null), () => (page.focused = false)];
  for (const lose of lost) {
    lose();
    move(300, 300);
    expect(fire(video, "wheel", wheel)).toBe(true);
    vi.advanceTimersByTime(100);
    expect(news()).toEqual([]);
    video.focus();
  }
});

test("the browser does nothing of its own with the mouse", () => {
  listen();
  // Menus, scrolling with the middle button, going back, dragging the image.
  for (const type of ["contextmenu", "mousedown", "mouseup", "auxclick", "dragstart"]) {
    expect(fire(video, type), type).toBe(false);
  }
});

test("nothing is written to the console", () => {
  const methods = ["log", "info", "warn", "error", "debug"] as const;
  const spies = methods.map((method) => vi.spyOn(console, method));
  const input = listen();
  everything();
  input.stop();
  for (const spy of spies) expect(spy).not.toHaveBeenCalled();
});
