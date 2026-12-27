import { type Area, type Point, type Position, areaOf, pointAt, positionAt } from "./area";
import { type CursorPosition, type CursorShape, decodeCursor } from "./peer";

/** The largest side of a cursor on the page. Browsers accept no more for CSS, and
 * nothing else would limit it: the client PC says how large its screen is, and
 * the images are also its own. */
const MAX_SIDE = 128;
/** How long the cursor of the client PC may take to get to where the technician
 * has moved it. After that, it is not going to. */
const FOLLOWS_WITHIN_MS = 1000;
/** It is there if it is no further than this, in pixels of its screen. */
const NEARBY = 3;
/** How long after that it counts as arrived. It may only be passing by, late,
 * where the technician has come back to. */
const ARRIVES_WITHIN_MS = 200;

/** A shape that came from the client PC, and the size that it was encoded for. */
type Shape = CursorShape & { scale?: number; worn?: Worn };

/** An image for the cursor of this PC, with its hot spot. */
type Worn = { url: string; hotX: number; hotY: number; width: number; height: number };

/**
 * Shows the cursor of the client PC.
 *
 * With control, the cursor of this PC takes its shape over the image, so it moves
 * without waiting for anything. It is the normal arrow where that shape would come
 * out of the image: the browser would not cut it, and what the client PC sends
 * must not be painted over the app. The one of the client PC is drawn over the image
 * where it is if the technician has no control or is somewhere else, and also if
 * it is not where the technician has left theirs: somebody else moves it, or it
 * does not obey. Not while the technician moves, as it always comes behind.
 *
 * The client PC may be hostile and send without end. So a message is only kept,
 * and what is done with the last ones is done once for each frame.
 */
export class ViewerCursor {
  readonly #video: HTMLVideoElement;
  readonly #control: boolean;
  /** Aborted by `stop`; every listener goes with it. */
  readonly #stopping = new AbortController();
  readonly #resized = new ResizeObserver(() => this.#show());
  /** Exactly over the image. It cuts what would come out of it: the client PC must
   * not paint over the app. */
  readonly #frame = document.createElement("div");
  readonly #drawn = document.createElement("canvas");
  /** By slot, so there are never more than slots. */
  readonly #shapes: (Shape | undefined)[] = [];
  /** The next frame, if something is to be shown with it. */
  #turn: number | undefined;
  /** There is never more than one image being encoded for CSS. */
  #isEncoding = false;
  /** What the client PC said last. */
  #remote: CursorPosition | undefined;
  /** Where the pointer of this PC is on the page, if the video hears of it. */
  #pointer: Point | null = null;
  /** Where the technician points to, if it is on the image. */
  #own: Position | null = null;
  /** The last one that there was. */
  #worn: Worn | undefined;
  /** The technician has just moved, and the client PC may not have followed yet. */
  #following = false;
  #patience: ReturnType<typeof setTimeout> | undefined;

  constructor(video: HTMLVideoElement, permissions: { control: boolean }) {
    this.#video = video;
    this.#control = permissions.control;
    const { style } = this.#frame;
    style.position = "fixed";
    style.overflow = "hidden";
    style.pointerEvents = "none";
    style.display = "none";
    this.#drawn.style.position = "absolute";
    this.#frame.append(this.#drawn);
    video.after(this.#frame);

    const { signal } = this.#stopping;
    if (this.#control) {
      for (const type of ["pointerdown", "pointermove", "pointerup"] as const) {
        video.addEventListener(type, (e) => this.#onPointer(e, positionAt(e, video, e.buttons !== 0)), { signal });
      }
      for (const type of ["pointerleave", "pointercancel"] as const) {
        video.addEventListener(type, () => this.#onPointer(null, null), { signal });
      }
    }
    // The size of the video on the page, that of its images, and the window.
    this.#resized.observe(video);
    video.addEventListener("resize", () => this.#show(), { signal });
    window.addEventListener("resize", () => this.#show(), { signal });
  }

  /** Takes a control message. It ignores those that are not about the cursor. */
  hear(data: Uint8Array): void {
    const message = this.#stopping.signal.aborted ? null : decodeCursor(data);
    if (!message) return;
    if (message.type === "cursor") {
      this.#remote = message;
    } else {
      forget(this.#shapes[message.slot]);
      this.#shapes[message.slot] = message;
    }
    this.#turn ??= requestAnimationFrame(() => {
      this.#turn = undefined;
      this.#show();
    });
  }

  /** Leaves everything as it was, for good. */
  stop(): void {
    this.#stopping.abort();
    clearTimeout(this.#patience);
    if (this.#turn !== undefined) cancelAnimationFrame(this.#turn);
    this.#resized.disconnect();
    this.#frame.remove();
    this.#video.style.cursor = "";
    this.#shapes.splice(0).forEach(forget);
    this.#remote = undefined;
  }

  #onPointer(pointer: Point | null, own: Position | null): void {
    this.#pointer = pointer && { clientX: pointer.clientX, clientY: pointer.clientY };
    // The browser also says that it moves when it is the page that has changed.
    if (own?.x !== this.#own?.x || own?.y !== this.#own?.y) {
      this.#own = own;
      this.#following = own !== null;
      this.#waitFor(FOLLOWS_WITHIN_MS);
    }
    this.#show();
  }

  #waitFor(ms: number): void {
    clearTimeout(this.#patience);
    this.#patience = setTimeout(() => {
      this.#following = false;
      this.#show();
    }, ms);
  }

  #show(): void {
    const remote = this.#remote;
    if (!remote) return;
    const shape = this.#shapes[remote.slot];
    const isTogether = this.#own !== null && this.#isNearby(remote, this.#own);
    if (isTogether && this.#following) this.#waitFor(ARRIVES_WITHIN_MS);
    const isOwn = isTogether || this.#following;
    if (shape && this.#own !== null) this.#encode(shape, remote.screenW);
    // Until it is ready it goes on with the one that it had.
    this.#worn = shape?.worn ?? this.#worn;
    this.#video.style.cursor = this.#cssOf(this.#worn, !remote.visible && isOwn);
    this.#draw(remote.visible && !isOwn ? shape : undefined, remote);
  }

  #isNearby(remote: CursorPosition, own: Position): boolean {
    const { videoWidth, videoHeight } = this.#video;
    const pixels = remote.screenW / 65535;
    const dx = (remote.x - own.x) * pixels;
    const dy = ((remote.y - own.y) * pixels * videoHeight) / videoWidth;
    return Math.abs(dx) <= NEARBY && Math.abs(dy) <= NEARBY;
  }

  /** What a pixel of the shape takes on the page. Not a number without an image. */
  #scaleOf({ w, h }: Shape, screenW: number): number {
    const largest = MAX_SIDE / Math.max(w, h);
    return Math.min(areaOf(this.#video).width / screenW, largest);
  }

  /** Draws the shape over the image, with its hot spot at that position. */
  #draw(shape: Shape | undefined, position: CursorPosition): void {
    const point = shape && pointAt(position, this.#video);
    this.#frame.style.display = point ? "" : "none";
    if (!point) return;
    const { w, h, hotX, hotY } = shape;
    const scale = this.#scaleOf(shape, position.screenW);
    paint(this.#drawn, shape);
    const area = areaOf(this.#video);
    lay(this.#frame, area);
    lay(this.#drawn, {
      left: point.clientX - area.left - hotX * scale,
      top: point.clientY - area.top - hotY * scale,
      width: w * scale,
      height: h * scale,
    });
  }

  /** What the cursor of this PC is where it is now. Only the normal arrow may be
   * out of the image, also while a button is held. */
  #cssOf(worn: Worn | undefined, isHidden: boolean): string {
    if (!this.#pointer) return "";
    const { clientX, clientY } = this.#pointer;
    const area = areaOf(this.#video);
    if (!isWithin(area, { left: clientX, top: clientY, width: 0, height: 0 })) return "";
    if (isHidden) return "none";
    if (!worn) return "";
    const { url, hotX, hotY, width, height } = worn;
    if (!isWithin(area, { left: clientX - hotX, top: clientY - hotY, width, height })) return "";
    return `url("${url}") ${hotX} ${hotY}, default`;
  }

  /** Makes that shape ready for the cursor of this PC. */
  #encode(shape: Shape, screenW: number): void {
    const scale = this.#scaleOf(shape, screenW);
    // At the end of the one that is being encoded it comes back here.
    if (!(scale > 0) || scale === shape.scale || this.#isEncoding) return;
    const { w, h } = shape;
    const image = document.createElement("canvas");
    paint(image, shape);
    const scaled = document.createElement("canvas");
    const width = (scaled.width = Math.max(1, Math.round(w * scale)));
    const height = (scaled.height = Math.max(1, Math.round(h * scale)));
    scaled.getContext("2d")!.drawImage(image, 0, 0, width, height);
    const hotX = Math.min(Math.floor(shape.hotX * scale), width - 1);
    const hotY = Math.min(Math.floor(shape.hotY * scale), height - 1);
    this.#isEncoding = true;
    scaled.toBlob((blob) => {
      this.#isEncoding = false;
      // Meanwhile there may be another shape in its slot.
      if (this.#shapes.includes(shape)) {
        // Also if it could not be: it would not be the next time either.
        shape.scale = scale;
        if (blob) {
          forget(shape);
          shape.worn = { url: URL.createObjectURL(blob), hotX, hotY, width, height };
        }
      }
      this.#show();
    });
  }
}

/** Puts the pixels of the shape in it, and nothing else. */
function paint(canvas: HTMLCanvasElement, { w, h, rgba }: CursorShape): void {
  canvas.width = w;
  canvas.height = h;
  canvas.getContext("2d")!.putImageData(new ImageData(rgba, w, h), 0, 0);
}

/** Not either if one of them is not a number. */
function isWithin(area: Area, { left, top, width, height }: Area): boolean {
  const [right, bottom] = [area.left + area.width, area.top + area.height];
  return left >= area.left && top >= area.top && left + width <= right && top + height <= bottom;
}

function lay({ style }: HTMLElement, { left, top, width, height }: Area): void {
  style.left = `${left}px`;
  style.top = `${top}px`;
  style.width = `${width}px`;
  style.height = `${height}px`;
}

/** Lets go of the image that CSS had. */
function forget(shape: Shape | undefined): void {
  if (shape?.worn) URL.revokeObjectURL(shape.worn.url);
}
