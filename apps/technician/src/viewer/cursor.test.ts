import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { ViewerCursor } from "./cursor";
import { ViewerInput } from "./input";

const encode = (message: object) => new TextEncoder().encode(JSON.stringify(message));

class FakeVideo extends EventTarget {
  tabIndex = -1;
  videoWidth = 1920;
  videoHeight = 1080;
  box = { left: 100, top: 50, width: 960, height: 540 };
  style = { cursor: "" };
  after = vi.fn((canvas: FakeCanvas) => (drawn = canvas));
  getBoundingClientRect() {
    return this.box;
  }
  focus() {}
  setPointerCapture() {}
}

type Painted = { from: unknown; w?: number; h?: number };

/** One that remembers what it has. */
class FakeCanvas {
  width = 300;
  height = 150;
  style: Record<string, string> = {};
  painted: Painted | undefined;
  removed = false;
  getContext() {
    return {
      putImageData: (data: FakeImageData) => (this.painted = { from: data.data[0] }),
      drawImage: (image: FakeCanvas, _x: number, _y: number, w?: number, h?: number) =>
        (this.painted = { from: image.painted?.from, w, h }),
    };
  }
  toBlob(done: (blob: unknown) => void) {
    encoding.push(() => done(this));
  }
  remove() {
    this.removed = true;
  }
}

class FakeImageData {
  constructor(
    readonly data: Uint8ClampedArray,
    readonly width: number,
    readonly height: number,
  ) {
    if (data.length !== width * height * 4) throw new RangeError("not its size");
  }
}

let video: FakeVideo;
/** The canvas over the image. */
let drawn: FakeCanvas;
/** The images that the browser is encoding. */
let encoding: (() => void)[];
/** The ones that CSS may use, by address. */
let urls: Map<string, FakeCanvas>;
let resized: () => void;
/** How many observers there are of the size of something. */
let observers: number;

beforeEach(() => {
  vi.useFakeTimers();
  video = new FakeVideo();
  encoding = [];
  urls = new Map();
  observers = 0;
  let count = 0;
  vi.stubGlobal("window", new EventTarget());
  vi.stubGlobal("devicePixelRatio", 1);
  vi.stubGlobal("document", Object.assign(new EventTarget(), {
    createElement: () => new FakeCanvas(),
    activeElement: video,
    hasFocus: () => true,
  }));
  vi.stubGlobal("ImageData", FakeImageData);
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) {
      resized = callback;
    }
    observe() {
      observers++;
    }
    disconnect() {
      observers--;
    }
  });
  vi.spyOn(URL, "createObjectURL").mockImplementation((image) => {
    const url = `blob:${++count}`;
    urls.set(url, image as unknown as FakeCanvas);
    return url;
  });
  vi.spyOn(URL, "revokeObjectURL").mockImplementation((url) => void urls.delete(url));
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function open(control = true) {
  return new ViewerCursor(video as unknown as HTMLVideoElement, { control });
}

/** Its first byte tells it from the others. */
function shape(slot: number, tint: number, size = { w: 32, h: 32, hotX: 4, hotY: 6 }) {
  const rgba = btoa(String.fromCharCode(tint).repeat(size.w * size.h * 4));
  return encode({ type: "cursorShape", slot, ...size, rgba });
}

const CENTRE = { x: 32768, y: 32768 };

function position(slot: number, at = CENTRE, visible = true, screenW = 1920) {
  return encode({ type: "cursor", ...at, visible, slot, screenW });
}

/** The technician points there. */
function point(clientX: number, clientY: number, type = "pointermove", buttons = 0) {
  video.dispatchEvent(Object.assign(new Event(type), { clientX, clientY, button: -1, buttons }));
}

function ready() {
  for (const done of encoding.splice(0)) done();
}

/** The tint of the cursor of this PC, or what CSS says if it has no image. */
function own() {
  const url = /^url\("(.*?)"\)/.exec(video.style.cursor)?.[1];
  return url === undefined ? video.style.cursor : urls.get(url)?.painted?.from;
}

/** The tint of the one drawn over the image. */
function remote() {
  return drawn.style.display === "none" ? null : drawn.painted?.from;
}

/** The middle of the image, on the page. */
const MIDDLE = [580, 320] as const;

describe("with control", () => {
  test("the pointer takes the last shape and does not wait for the client PC", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    point(...MIDDLE);
    ready();
    expect(own()).toBe(7);
    // It moves, and nothing comes.
    point(200, 100);
    point(300, 200);
    expect(own()).toBe(7);
    expect(remote()).toBeNull();
    cursor.hear(shape(1, 8));
    cursor.hear(position(1));
    ready();
    expect(own()).toBe(8);
    // One that it already had.
    cursor.hear(position(0));
    expect(own()).toBe(7);
    expect(encoding).toHaveLength(0);
    // Another one in the place of the first, which is let go.
    cursor.hear(shape(0, 9));
    cursor.hear(position(0));
    ready();
    expect(own()).toBe(9);
    expect(urls.size).toBe(2);
  });

  test("without a shape it is the normal arrow", () => {
    const cursor = open();
    point(...MIDDLE);
    cursor.hear(position(3));
    expect(video.style.cursor).toBe("");
    expect(remote()).toBeNull();
  });

  test("outside of the image it is the normal arrow, and the client's is drawn", () => {
    const cursor = open();
    video.box = { left: 0, top: 0, width: 960, height: 960 };
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    expect(remote()).toBe(7);
    point(480, 480);
    ready();
    expect([own(), remote()]).toEqual([7, null]);
    // One of the black bands, and out of the video.
    point(480, 100);
    expect([own(), remote()]).toEqual(["", 7]);
    point(480, 480);
    expect([own(), remote()]).toEqual([7, null]);
    video.dispatchEvent(new Event("pointerleave"));
    expect([own(), remote()]).toEqual(["", 7]);
  });

  test("there are never two while the technician moves", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    // In circles, so it goes again and again by where it has been.
    const way = [...Array(200)].map((_, i) => [580 + 90 * Math.cos(i / 9), 320 + 90 * Math.sin(i / 9)] as const);
    way.forEach((at, i) => {
      point(...at);
      vi.advanceTimersByTime(8);
      // Late, as the client PC always is.
      const [x, y] = way[Math.max(0, i - 56)]!;
      const late = { x: ((x - 100) / 959) * 65535, y: ((y - 50) / 539) * 65535 };
      cursor.hear(position(0, { x: Math.round(late.x), y: Math.round(late.y) }));
      expect(remote()).toBeNull();
      vi.advanceTimersByTime(8);
    });
  });

  test("somebody else who moves it is seen", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    point(...MIDDLE);
    // It has followed, a pixel away.
    cursor.hear(position(0, { x: 32768 + 34, y: 32768 - 60 }));
    vi.advanceTimersByTime(200);
    expect(remote()).toBeNull();
    cursor.hear(position(0, { x: 40000, y: 32768 }));
    expect(remote()).toBe(7);
    // The technician moves again, and only theirs is left.
    point(500, 300);
    expect(remote()).toBeNull();
  });

  test("one that is somewhere else, also above or below, is seen", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    point(...MIDDLE);
    cursor.hear(position(0, { x: 32768, y: 34000 }));
    vi.advanceTimersByTime(1000);
    expect(remote()).toBe(7);
  });

  test("passing by where the technician has come back to is not arriving", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    point(...MIDDLE);
    point(700, 320);
    point(...MIDDLE);
    // It comes behind: it goes by here, and then to the other place.
    cursor.hear(position(0));
    vi.advanceTimersByTime(50);
    cursor.hear(position(0, { x: 40000, y: 32768 }));
    expect(remote()).toBeNull();
    vi.advanceTimersByTime(50);
    cursor.hear(position(0));
    expect(remote()).toBeNull();
  });

  test("dragging out of the image it goes on at its edge", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0, { x: 65535, y: 32768 }));
    point(1200, 320, "pointermove", 1);
    ready();
    expect([own(), remote()]).toEqual([7, null]);
  });

  test("one that does not follow is seen after a second", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0, { x: 10, y: 10 }));
    point(...MIDDLE);
    vi.advanceTimersByTime(999);
    expect(remote()).toBeNull();
    // The browser says the same again, which is not moving.
    point(...MIDDLE);
    vi.advanceTimersByTime(1);
    expect(remote()).toBe(7);
  });

  test("hidden there is hidden here", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    point(...MIDDLE);
    ready();
    cursor.hear(position(0, CENTRE, false));
    expect([own(), remote()]).toEqual(["none", null]);
    cursor.hear(position(0));
    expect([own(), remote()]).toEqual([7, null]);
    // Whoever moves without the client PC following would not see where.
    cursor.hear(position(0, CENTRE, false));
    point(200, 100);
    expect(own()).toBe("none");
    vi.advanceTimersByTime(1000);
    expect([own(), remote()]).toEqual([7, null]);
  });
});

test("without control the pointer is the normal arrow, and the client's is drawn", () => {
  const cursor = open(false);
  cursor.hear(shape(0, 7));
  cursor.hear(position(0));
  point(...MIDDLE);
  ready();
  expect([own(), remote()]).toEqual(["", 7]);
  cursor.hear(position(0, CENTRE, false));
  expect(remote()).toBeNull();
});

describe("size", () => {
  test("it is that of the image, and so is the hot spot", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    // Half of the original, then a third.
    expect([drawn.style.width, drawn.style.height]).toEqual(["16px", "16px"]);
    point(...MIDDLE);
    ready();
    expect(video.style.cursor).toMatch(/ 2 3, default$/);
    expect([...urls.values()].map((image) => image.painted)).toEqual([{ from: 7, w: 16, h: 16 }]);
    video.box = { left: 100, top: 50, width: 640, height: 360 };
    resized();
    ready();
    expect(video.style.cursor).toMatch(/ 1 2, default$/);
    // The one before is let go.
    expect([...urls.values()].map((image) => image.painted)).toEqual([{ from: 7, w: 11, h: 11 }]);
  });

  test("it is that of the screen, although the images are smaller", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    expect(drawn.style.width).toBe("16px");
    // As while something moves on a slow network.
    Object.assign(video, { videoWidth: 960, videoHeight: 540 });
    video.dispatchEvent(new Event("resize"));
    expect([drawn.style.width, drawn.style.height]).toEqual(["16px", "16px"]);
    // A monitor of 4K, whose images always are.
    cursor.hear(position(0, CENTRE, true, 3840));
    expect(drawn.style.width).toBe("8px");
    point(...MIDDLE);
    ready();
    expect([...urls.values()].map((image) => image.painted?.w)).toEqual([8]);
  });

  test("it is never larger than a browser accepts", () => {
    video.box = { left: 0, top: 0, width: 19200, height: 10800 };
    const cursor = open();
    cursor.hear(shape(0, 7, { w: 48, h: 24, hotX: 47, hotY: 23 }));
    cursor.hear(position(0));
    point(300, 300);
    ready();
    expect([...urls.values()].map(({ width, height }) => [width, height])).toEqual([[128, 64]]);
    expect(video.style.cursor).toMatch(/ 125 61, default$/);
  });

  test("the last size and the last shape win, whatever ends first", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    point(...MIDDLE);
    video.box = { left: 100, top: 50, width: 640, height: 360 };
    resized();
    encoding.reverse();
    ready();
    expect([...urls.values()].map(({ width }) => width)).toEqual([11]);
    video.box = { left: 100, top: 50, width: 960, height: 540 };
    resized();
    cursor.hear(shape(0, 8));
    cursor.hear(position(0));
    encoding.reverse();
    ready();
    expect(own()).toBe(8);
    expect(urls.size).toBe(1);
  });
});

/** The cursor of the client PC has to be drawn where a click would land. */
test("the place where it is drawn is the one that input.ts gives back", () => {
  const moves: object[] = [];
  const send = (_: string, data: Uint8Array) => {
    const event = JSON.parse(new TextDecoder().decode(data));
    if (event.type === "mouseMove") moves.push({ x: event.x, y: event.y });
  };
  const element = video as unknown as HTMLVideoElement;
  const input = new ViewerInput({ send }, element, { control: true });
  const cursor = open(false);
  const hot = { hotX: 5, hotY: 9 };
  cursor.hear(shape(0, 7, { w: 20, h: 30, ...hot }));
  for (const [left, top, width, height] of [
    [100, 50, 960, 540],
    [0.4, 12.7, 1333.3, 911.1],
    [0, 0, 700, 1300],
  ] as const) {
    for (const ratio of [1, 1.25, 1.5, 2]) {
      vi.stubGlobal("devicePixelRatio", ratio);
      video.box = { left, top, width, height };
      const scale = Math.min(width / 1920, height / 1080);
      for (const at of [0, 1, 34, 4660, 32768, 65500, 65535]) {
        const expected = { x: at, y: 65535 - at };
        cursor.hear(position(0, expected));
        const [x, y] = [parseFloat(drawn.style.left!), parseFloat(drawn.style.top!)];
        point(x + hot.hotX * scale, y + hot.hotY * scale);
        vi.advanceTimersByTime(10);
        expect(moves.at(-1)).toEqual(expected);
      }
    }
  }
  input.stop();
});

test("what is not right is ignored", () => {
  const cursor = open();
  cursor.hear(shape(0, 7));
  cursor.hear(position(0));
  cursor.hear(shape(64, 8));
  cursor.hear(position(64, { x: 0, y: 0 }));
  cursor.hear(encode({ type: "stats", fps: 60, hardware: true, relayed: false }));
  cursor.hear(new Uint8Array([123]));
  expect([remote(), drawn.style.left]).toEqual([7, `${100 + (32768 / 65535) * 959 - 2}px`]);
});

test("without an image there is nothing to draw on", () => {
  video.videoWidth = 0;
  video.videoHeight = 0;
  const cursor = open();
  cursor.hear(shape(0, 7));
  cursor.hear(position(0));
  point(...MIDDLE);
  expect([video.style.cursor, remote()]).toEqual(["", null]);
  expect(encoding).toHaveLength(0);
  // It comes, and says its size.
  Object.assign(video, { videoWidth: 1920, videoHeight: 1080 });
  video.dispatchEvent(new Event("resize"));
  expect(remote()).toBe(7);
});

test("stopping leaves everything as it was", () => {
  const cursor = open();
  cursor.hear(shape(0, 7));
  cursor.hear(shape(1, 8));
  cursor.hear(position(0));
  point(...MIDDLE);
  ready();
  cursor.hear(position(1));
  expect(observers).toBe(1);
  cursor.stop();
  ready();
  expect(drawn.removed).toBe(true);
  expect(video.style.cursor).toBe("");
  expect(urls.size).toBe(0);
  expect(vi.getTimerCount()).toBe(0);
  expect(observers).toBe(0);
  cursor.hear(shape(0, 7));
  cursor.hear(position(0));
  point(200, 100);
  ready();
  expect(video.style.cursor).toBe("");
  expect(urls.size).toBe(0);
});
