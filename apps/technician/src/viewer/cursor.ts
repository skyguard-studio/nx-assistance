import { type Area, type Position, areaOf, pointAt, positionAt } from "./area";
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

/** A shape that came from the client PC, and how it was drawn for CSS. */
type Shape = {
  image: HTMLCanvasElement;
  hotX: number;
  hotY: number;
  scale?: number;
  url?: string;
  css?: string;
};

/**
 * Shows the cursor of the client PC.
 *
 * With control, the cursor of this PC takes its shape over the image, so it moves
 * without waiting for anything. The one of the client PC is drawn over the image
 * where it is if the technician has no control or is somewhere else, and also if
 * it is not where the technician has left theirs: somebody else moves it, or it
 * does not obey. Not while the technician moves, as it always comes behind.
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
  /** What the client PC said last. */
  #remote: CursorPosition | undefined;
  /** Where the technician points to, if it is on the image. */
  #own: Position | null = null;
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
        video.addEventListener(type, (e) => this.#onPointer(positionAt(e, video, e.buttons !== 0)), { signal });
      }
      for (const type of ["pointerleave", "pointercancel"] as const) {
        video.addEventListener(type, () => this.#onPointer(null), { signal });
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
    if (message?.type === "cursorShape") this.#keep(message);
    if (message?.type === "cursor") this.#remote = message;
    if (message) this.#show();
  }

  /** Leaves everything as it was, for good. */
  stop(): void {
    this.#stopping.abort();
    clearTimeout(this.#patience);
    this.#resized.disconnect();
    this.#frame.remove();
    this.#video.style.cursor = "";
    this.#shapes.splice(0).forEach(forget);
  }

  #keep({ slot, w, h, hotX, hotY, rgba }: CursorShape): void {
    const image = document.createElement("canvas");
    image.width = w;
    image.height = h;
    image.getContext("2d")!.putImageData(new ImageData(rgba, w, h), 0, 0);
    forget(this.#shapes[slot]);
    this.#shapes[slot] = { image, hotX, hotY };
  }

  #onPointer(own: Position | null): void {
    // The browser also says that it moves when it is the page that has changed.
    if (own?.x === this.#own?.x && own?.y === this.#own?.y) return;
    this.#own = own;
    this.#following = own !== null;
    this.#waitFor(FOLLOWS_WITHIN_MS);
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
    if (this.#own === null) this.#video.style.cursor = "";
    else if (!remote.visible && isOwn) this.#video.style.cursor = "none";
    else if (shape) this.#dress(shape, remote.screenW);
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
  #scaleOf({ image }: Shape, screenW: number): number {
    const largest = MAX_SIDE / Math.max(image.width, image.height);
    return Math.min(areaOf(this.#video).width / screenW, largest);
  }

  /** Draws the shape over the image, with its hot spot at that position. */
  #draw(shape: Shape | undefined, position: CursorPosition): void {
    const point = shape && pointAt(position, this.#video);
    this.#frame.style.display = point ? "" : "none";
    if (!point) return;
    const { image, hotX, hotY } = shape;
    const scale = this.#scaleOf(shape, position.screenW);
    // Another size also clears it.
    this.#drawn.width = image.width;
    this.#drawn.height = image.height;
    this.#drawn.getContext("2d")!.drawImage(image, 0, 0);
    const area = areaOf(this.#video);
    lay(this.#frame, area);
    lay(this.#drawn, {
      left: point.clientX - area.left - hotX * scale,
      top: point.clientY - area.top - hotY * scale,
      width: image.width * scale,
      height: image.height * scale,
    });
  }

  /** Gives that shape to the cursor of this PC. */
  #dress(shape: Shape, screenW: number): void {
    const { image, hotX, hotY } = shape;
    const scale = this.#scaleOf(shape, screenW);
    // Until it is ready it goes on with the one that it had.
    if (shape.css) this.#video.style.cursor = shape.css;
    if (!(scale > 0) || scale === shape.scale) return;
    shape.scale = scale;
    const scaled = document.createElement("canvas");
    scaled.width = Math.max(1, Math.round(image.width * scale));
    scaled.height = Math.max(1, Math.round(image.height * scale));
    scaled.getContext("2d")!.drawImage(image, 0, 0, scaled.width, scaled.height);
    scaled.toBlob((blob) => {
      // Meanwhile there may be another size, or another shape in its slot.
      if (!blob || shape.scale !== scale || !this.#shapes.includes(shape)) return;
      forget(shape);
      shape.url = URL.createObjectURL(blob);
      const x = Math.min(Math.floor(hotX * scale), scaled.width - 1);
      const y = Math.min(Math.floor(hotY * scale), scaled.height - 1);
      shape.css = `url("${shape.url}") ${x} ${y}, default`;
      this.#show();
    });
  }
}

function lay({ style }: HTMLElement, { left, top, width, height }: Area): void {
  style.left = `${left}px`;
  style.top = `${top}px`;
  style.width = `${width}px`;
  style.height = `${height}px`;
}

/** Lets go of the image that CSS had. */
function forget(shape: Shape | undefined): void {
  if (shape?.url) URL.revokeObjectURL(shape.url);
}
