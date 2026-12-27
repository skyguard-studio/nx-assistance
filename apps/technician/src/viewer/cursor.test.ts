import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import type { Area } from "./area";
import { ViewerCursor } from "./cursor";
import { ViewerInput } from "./input";

const encode = (message: object) => new TextEncoder().encode(JSON.stringify(message));

class FakeVideo extends EventTarget {
  tabIndex = -1;
  videoWidth = 1920;
  videoHeight = 1080;
  box = { left: 100, top: 50, width: 960, height: 540 };
  style = { cursor: "" };
  after = vi.fn((element: FakeCanvas) => {
    box = element;
    drawn = element.inside!;
  });
  getBoundingClientRect() {
    return this.box;
  }
  focus() {}
  setPointerCapture() {}
}

type Painted = { from: unknown; w?: number; h?: number };

/** One that remembers what it has. The box around it is one too. */
class FakeCanvas {
  width = 300;
  height = 150;
  style: Record<string, string> = {};
  painted: Painted | undefined;
  inside: FakeCanvas | undefined;
  removed = false;
  getContext() {
    paintings++;
    return {
      putImageData: (data: FakeImageData) => (this.painted = { from: data.data[0] }),
      drawImage: (image: FakeCanvas, _x: number, _y: number, w?: number, h?: number) =>
        (this.painted = { from: image.painted?.from, w, h }),
    };
  }
  toBlob(done: (blob: FakeCanvas | null) => void) {
    encoding.push(() => done(this));
  }
  append(element: FakeCanvas) {
    this.inside = element;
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
/** How many times something has been painted. */
let paintings: number;
/** What waits for the next frame, by its number. */
let turns: Map<number, () => void>;
/** The canvas over the image, and the box that cuts it. */
let drawn: FakeCanvas;
let box: FakeCanvas;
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
  turns = new Map();
  paintings = 0;
  observers = 0;
  let count = 0;
  vi.stubGlobal("window", new EventTarget());
  vi.stubGlobal("devicePixelRatio", 1);
  vi.stubGlobal("requestAnimationFrame", (turn: () => void) => {
    turns.set(++count, turn);
    return count;
  });
  vi.stubGlobal("cancelAnimationFrame", (turn: number) => turns.delete(turn));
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

/** The browser paints the page. */
function frame() {
  const now = [...turns.values()];
  turns.clear();
  for (const turn of now) turn();
}

/** The browser ends what it is encoding, and what comes after. */
function ready() {
  frame();
  while (encoding.length > 0) encoding.shift()!();
}

/** The tint of the cursor of this PC, or what CSS says if it has no image. */
function own() {
  frame();
  const url = /^url\("(.*?)"\)/.exec(video.style.cursor)?.[1];
  return url === undefined ? video.style.cursor : urls.get(url)?.painted?.from;
}

/** The tint of the one drawn over the image. */
function remote() {
  frame();
  return box.style.display === "none" ? null : drawn.painted?.from;
}

/** Its size on the page. */
function size() {
  frame();
  return [drawn.style.width, drawn.style.height];
}

/** Where the one drawn over the image is on the page, with what is cut. */
function whole() {
  frame();
  const [outer, inner] = [box, drawn].map(({ style }) => ({
    left: parseFloat(style.left!),
    top: parseFloat(style.top!),
    width: parseFloat(style.width!),
    height: parseFloat(style.height!),
  })) as [Area, Area];
  const [left, top] = [outer.left + inner.left, outer.top + inner.top];
  return { outer, left, top, right: left + inner.width, bottom: top + inner.height };
}

/** What is seen of it. */
function seen() {
  const { outer, left, top, right, bottom } = whole();
  if (box.style.overflow !== "hidden") return { left, top, right, bottom };
  return {
    left: Math.max(left, outer.left),
    top: Math.max(top, outer.top),
    right: Math.min(right, outer.left + outer.width),
    bottom: Math.min(bottom, outer.top + outer.height),
  };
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
    expect([own(), remote()]).toEqual(["", null]);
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
    frame();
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
    frame();
    vi.advanceTimersByTime(50);
    cursor.hear(position(0, { x: 40000, y: 32768 }));
    expect(remote()).toBeNull();
    vi.advanceTimersByTime(50);
    cursor.hear(position(0));
    expect(remote()).toBeNull();
  });

  test("dragging out of the image it is the normal arrow, also if it is hidden there", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0, { x: 65535, y: 32768 }));
    point(1000, 320, "pointermove", 1);
    ready();
    expect([own(), remote()]).toEqual([7, null]);
    point(1200, 320, "pointermove", 1);
    expect([own(), remote()]).toEqual(["", null]);
    cursor.hear(position(0, { x: 65535, y: 32768 }, false));
    expect([own(), remote()]).toEqual(["", null]);
    // Back over it, at the same place for the client PC.
    point(1059, 320, "pointermove", 1);
    expect(own()).toBe("none");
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
    expect(size()).toEqual(["16px", "16px"]);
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
    expect(size()).toEqual(["16px", "16px"]);
    // As while something moves on a slow network.
    Object.assign(video, { videoWidth: 960, videoHeight: 540 });
    video.dispatchEvent(new Event("resize"));
    expect(size()).toEqual(["16px", "16px"]);
    // A monitor of 4K, whose images always are.
    cursor.hear(position(0, CENTRE, true, 3840));
    expect(size()).toEqual(["8px", "8px"]);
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

  test("the last size and the last shape win", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    point(...MIDDLE);
    video.box = { left: 100, top: 50, width: 640, height: 360 };
    resized();
    ready();
    expect([...urls.values()].map(({ width }) => width)).toEqual([11]);
    video.box = { left: 100, top: 50, width: 960, height: 540 };
    resized();
    cursor.hear(shape(0, 8));
    cursor.hear(position(0));
    ready();
    expect(own()).toBe(8);
    expect(urls.size).toBe(1);
  });
});

/** The client PC may be hostile, and it may send without end. */
describe("many messages", () => {
  /** Shapes and sizes that change with each message. */
  function flood(cursor: ViewerCursor, count: number, each = () => {}) {
    for (let i = 1; i <= count; i++) {
      cursor.hear(shape(0, i % 100));
      cursor.hear(position(0, CENTRE, true, 960 + i));
      each();
    }
  }

  test("only one image is encoded at a time, and it ends with the last one", () => {
    const cursor = open();
    let most = 0;
    let ended = 0;
    point(...MIDDLE);
    flood(cursor, 500, () => {
      frame();
      most = Math.max(most, encoding.length);
      // Some end in the middle.
      if (++ended % 7 === 0) encoding.shift()?.();
      most = Math.max(most, encoding.length);
      expect(urls.size).toBeLessThanOrEqual(1);
    });
    expect(most).toBe(1);
    cursor.hear(shape(0, 123, { w: 48, h: 48, hotX: 4, hotY: 6 }));
    cursor.hear(position(0, CENTRE, true, 480));
    ready();
    expect(own()).toBe(123);
    expect([...urls.values()].map(({ width }) => width)).toEqual([96]);
  });

  test("also with the shapes of many places", () => {
    const cursor = open();
    point(...MIDDLE);
    for (let slot = 0; slot < 64; slot++) {
      cursor.hear(shape(slot, slot));
      cursor.hear(position(slot));
      frame();
      expect(encoding).toHaveLength(1);
    }
    ready();
    expect(own()).toBe(63);
  });

  test("what comes between two frames is done once", () => {
    const cursor = open(false);
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    frame();
    const before = paintings;
    flood(cursor, 500);
    expect(paintings).toBe(before);
    expect(turns.size).toBe(1);
    cursor.hear(shape(0, 123));
    frame();
    expect(paintings).toBe(before + 1);
    expect(remote()).toBe(123);
    expect(turns.size).toBe(0);
  });

  test("stopping in the middle leaves nothing to do", () => {
    const cursor = open();
    point(...MIDDLE);
    flood(cursor, 5, frame);
    cursor.hear(shape(0, 8));
    cursor.stop();
    expect(turns.size).toBe(0);
    encoding.shift()!();
    expect([encoding.length, turns.size, urls.size]).toEqual([0, 0, 0]);
    expect(video.style.cursor).toBe("");
  });

  test("an image that the browser cannot encode is not tried again", () => {
    vi.spyOn(FakeCanvas.prototype, "toBlob").mockImplementation((done) => void encoding.push(() => done(null)));
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    point(...MIDDLE);
    frame();
    encoding.shift()!();
    frame();
    expect(encoding).toHaveLength(0);
    expect(own()).toBe("");
  });
});

/** The client PC may be hostile, and there are buttons and notices around. */
describe("the one drawn over the image does not leave it", () => {
  /** Where the video is, the size of its images, and where that leaves them. */
  const PLACES = [
    [{ left: 100, top: 50, width: 960, height: 540 }, [1920, 1080], { left: 100, top: 50, right: 1060, bottom: 590 }],
    // Bands above and below, at both sides, and with images of another shape.
    [{ left: 0, top: 0, width: 960, height: 960 }, [1920, 1080], { left: 0, top: 210, right: 960, bottom: 750 }],
    [{ left: 10, top: 20, width: 1200, height: 540 }, [1920, 1080], { left: 130, top: 20, right: 1090, bottom: 560 }],
    [{ left: 10, top: 20, width: 1200, height: 540 }, [1000, 1000], { left: 340, top: 20, right: 880, bottom: 560 }],
    // Smaller than the cursor.
    [{ left: 10, top: 20, width: 60, height: 60 }, [1000, 1000], { left: 10, top: 20, right: 70, bottom: 80 }],
  ] as const;

  test("the box that cuts it is on the page, and clicks go through it", () => {
    open(false);
    expect(box.style).toMatchObject({ position: "fixed", overflow: "hidden", pointerEvents: "none" });
    expect(drawn.style.position).toBe("absolute");
  });

  test("it has a limit of size, whatever the client PC says", () => {
    const cursor = open(false);
    cursor.hear(shape(0, 7, { w: 48, h: 48, hotX: 12, hotY: 24 }));
    cursor.hear(position(0, { x: 0, y: 0 }, true, 1));
    expect(size()).toEqual(["128px", "128px"]);
    // With its hot spot in the same place.
    expect([whole().left, whole().top]).toEqual([68, -14]);
    // Images of almost nothing are not a way around it either.
    Object.assign(video, { videoWidth: 16, videoHeight: 9 });
    video.dispatchEvent(new Event("resize"));
    cursor.hear(shape(0, 7, { w: 48, h: 24, hotX: 0, hotY: 0 }));
    cursor.hear(position(0, CENTRE, true, 16));
    expect(size()).toEqual(["128px", "64px"]);
  });

  test.each([1, 1920])("at the corners it is cut, for a screen of %i", (screenW) => {
    const cursor = open(false);
    for (const [box, [videoWidth, videoHeight], area] of PLACES) {
      for (const [hotX, hotY] of [[0, 0], [47, 0], [0, 47], [47, 47]] as const) {
        cursor.hear(shape(0, 7, { w: 48, h: 48, hotX, hotY }));
        for (const [x, y] of [[0, 0], [65535, 0], [0, 65535], [65535, 65535]] as const) {
          cursor.hear(position(0, { x, y }, true, screenW));
          // The place changes with the cursor already there.
          video.box = box;
          Object.assign(video, { videoWidth, videoHeight });
          resized();
          const { left, top, right, bottom } = seen();
          expect(left).toBeGreaterThanOrEqual(area.left);
          expect(top).toBeGreaterThanOrEqual(area.top);
          expect(right).toBeLessThanOrEqual(area.right);
          expect(bottom).toBeLessThanOrEqual(area.bottom);
          // Cut and not moved: its hot spot goes on at the corner.
          const scale = parseFloat(drawn.style.width!) / 48;
          expect(whole().left + hotX * scale).toBeCloseTo(x ? area.right - 1 : area.left);
          expect(whole().top + hotY * scale).toBeCloseTo(y ? area.bottom - 1 : area.top);
          expect(right).toBeGreaterThan(left);
          expect(bottom).toBeGreaterThan(top);
        }
      }
    }
  });

  test("a normal one is whole, and at an edge only what comes out is missing", () => {
    const cursor = open(false);
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    const left = 100 + (32768 / 65535) * 959 - 2;
    const top = 50 + (32768 / 65535) * 539 - 3;
    expect(seen().left).toBeCloseTo(left);
    expect(seen().top).toBeCloseTo(top);
    expect(seen().right).toBeCloseTo(left + 16);
    expect(seen().bottom).toBeCloseTo(top + 16);
    cursor.hear(position(0, { x: 65535, y: 32768 }));
    expect([whole().left, whole().right]).toEqual([1057, 1073]);
    expect([seen().left, seen().right]).toEqual([1057, 1060]);
    expect(seen().bottom - seen().top).toBeCloseTo(16);
  });
});

/** Nor does the one that this PC paints, which the browser does not cut. */
describe("the shape that the pointer takes does not leave the image", () => {
  /** What the pointer would cover on the page, with the shape that it has. */
  function covered(x: number, y: number) {
    const [, url, hotX, hotY] = /^url\("(.*?)"\) (\d+) (\d+), default$/.exec(video.style.cursor)!;
    const { width, height } = urls.get(url!)!;
    const [left, top] = [x - Number(hotX), y - Number(hotY)];
    return { left, top, right: left + width, bottom: top + height };
  }

  const AREA = { left: 340, top: 20, right: 880, bottom: 560 };
  const isInside = (box: typeof AREA) =>
    box.left >= AREA.left && box.top >= AREA.top && box.right <= AREA.right && box.bottom <= AREA.bottom;

  test.each([
    [1, 0],
    [1, 1],
    [1920, 0],
    [1920, 1],
  ])("for a screen of %i, with %i buttons held", (screenW, buttons) => {
    const cursor = open();
    // With bands at both sides.
    video.box = { left: 10, top: 20, width: 1200, height: 540 };
    Object.assign(video, { videoWidth: 1000, videoHeight: 1000 });
    for (const [hotX, hotY] of [[0, 0], [47, 0], [0, 47], [47, 47], [20, 24]] as const) {
      cursor.hear(shape(0, 7, { w: 48, h: 48, hotX, hotY }));
      cursor.hear(position(0, CENTRE, true, screenW));
      point(610, 290, "pointermove", buttons);
      ready();
      const middle = covered(610, 290);
      expect(own()).toBe(7);
      let [worn, normal] = [0, 0];
      for (let x = -200; x <= 1400; x += 9) {
        for (let y = -200; y <= 800; y += 9) {
          point(x, y, "pointermove", buttons);
          const box = {
            left: middle.left + x - 610,
            top: middle.top + y - 290,
            right: middle.right + x - 610,
            bottom: middle.bottom + y - 290,
          };
          const isOn = isInside({ left: x, top: y, right: x, bottom: y });
          expect(own()).toBe(isInside(box) && isOn ? 7 : "");
          if (own() === 7) worn++;
          else normal++;
        }
      }
      expect(worn).toBeGreaterThan(1000);
      expect(normal).toBeGreaterThan(1000);
    }
  });

  test("it is looked at again when something else changes", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    // Its 16 pixels end one before the right edge.
    point(1045, 320);
    ready();
    expect(own()).toBe(7);
    // A larger one does not fit there.
    cursor.hear(position(0, CENTRE, true, 960));
    ready();
    expect(own()).toBe("");
    cursor.hear(position(0));
    ready();
    expect(own()).toBe(7);
    // Nor one whose hot spot is further to the left.
    cursor.hear(shape(1, 8, { w: 32, h: 32, hotX: 0, hotY: 6 }));
    cursor.hear(position(1));
    ready();
    expect(own()).toBe("");
    cursor.hear(position(0));
    expect(own()).toBe(7);
    // The image moves away under it.
    video.box = { left: 90, top: 50, width: 960, height: 540 };
    resized();
    expect(own()).toBe("");
  });

  test("the one before stays until the next is ready, but not over the edge", () => {
    const cursor = open();
    cursor.hear(shape(0, 7));
    cursor.hear(position(0));
    point(...MIDDLE);
    ready();
    cursor.hear(shape(1, 8));
    cursor.hear(position(1));
    expect(own()).toBe(7);
    point(1055, 320);
    expect(own()).toBe("");
    point(...MIDDLE);
    expect(own()).toBe(7);
    ready();
    expect(own()).toBe(8);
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
        point(whole().left + hot.hotX * scale, whole().top + hot.hotY * scale);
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
  expect(remote()).toBe(7);
  expect(whole().left).toBeCloseTo(100 + (32768 / 65535) * 959 - 2);
});

test("without an image there is nothing to draw on", () => {
  video.videoWidth = 0;
  video.videoHeight = 0;
  const cursor = open();
  cursor.hear(shape(0, 7));
  cursor.hear(position(0));
  point(...MIDDLE);
  expect([own(), remote()]).toEqual(["", null]);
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
  // The other one is being encoded.
  cursor.hear(position(1));
  frame();
  expect([encoding.length, observers]).toEqual([1, 1]);
  cursor.stop();
  ready();
  expect(box.removed).toBe(true);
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
