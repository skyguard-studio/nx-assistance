import type { ViewerPeer } from "./peer";

/** A place on the image: 0 is its first pixel and 65535 its last one. */
type Position = { x: number; y: number };
type Point = { clientX: number; clientY: number };
type Area = { left: number; top: number; width: number; height: number };
type PhysicalKey = { scancode: number; extended: boolean };

/** What the client PC reads: `InputEvent` in `nx-protocol`. */
type InputEvent =
  | ({ type: "mouseMove" } & Position)
  | { type: "mouseButton"; button: number; down: boolean }
  | { type: "wheel"; dx: number; dy: number }
  | ({ type: "key"; down: boolean } & PhysicalKey)
  | { type: "releaseAll" };

/** Between two movements, so there are at most 125 per second. */
const MOVE_INTERVAL_MS = 8;

/** The bit of `MouseEvent.buttons` for each `MouseEvent.button`. */
const BUTTON_BITS = [1, 4, 2, 8, 16];

/**
 * Sends to the client PC what the technician does over the image: the mouse, and
 * the keyboard while the `<video>` has the focus. A click gives it.
 *
 * Without the permission to control it does nothing. It logs nothing, and keeps
 * only which keys and buttons are down.
 */
export class ViewerInput {
  readonly #peer: Pick<ViewerPeer, "send">;
  readonly #video: HTMLVideoElement;
  /** Aborted by `stop`; every listener goes with it. */
  readonly #stopping = new AbortController();
  /** What the client PC has been told that is down. */
  readonly #keys = new Set<number>();
  readonly #buttons = new Set<number>();
  /** The last position that was sent. */
  #sent: Position | undefined;
  /** A newer one, which waits for its turn. */
  #waiting: Position | undefined;
  #turn: ReturnType<typeof setTimeout> | undefined;

  constructor(
    peer: Pick<ViewerPeer, "send">,
    video: HTMLVideoElement,
    permissions: { control: boolean },
  ) {
    this.#peer = peer;
    this.#video = video;
    if (permissions.control) this.#listen();
    else this.#stopping.abort();
  }

  /**
   * A key, from the browser or from anywhere else, such as a hook of Windows with
   * those that the browser never sees. `repeat` if it was already down.
   */
  key({ scancode, extended, down, repeat }: PhysicalKey & { down: boolean; repeat: boolean }): void {
    if (this.#stopping.signal.aborted || scancode < 1 || scancode > 0x7f) return;
    // Hooks say that the right Shift is extended. The messages of Windows do not.
    if (scancode === 0x36) extended = false;
    const id = scancode | (extended ? 0x100 : 0);
    if (down) {
      // After letting go of everything, a key that is still down has to be
      // pressed again: whoever left the viewer does not expect it to go on
      // typing there on their return, and maybe without its Ctrl.
      if (!this.#hasFocus() || (repeat && !this.#keys.has(id))) return;
      this.#keys.add(id);
    } else if (!this.#keys.delete(id)) return;
    this.#send("input", { type: "key", scancode, extended, down });
  }

  /** Lifts everything and stops listening, for good. */
  stop(): void {
    if (this.#stopping.signal.aborted) return;
    this.#stopping.abort();
    clearTimeout(this.#turn);
    this.#releaseAll();
  }

  #listen(): void {
    const video = this.#video;
    const { signal } = this.#stopping;
    // Without it, it cannot have the focus.
    video.tabIndex = 0;
    // `pointermove` waits for the next frame, and `pointerrawupdate` does not.
    // The other buttons, once one is down, have no event of their own.
    for (const type of ["pointerdown", "pointerrawupdate", "pointermove", "pointerup"] as const) {
      video.addEventListener(type, (e) => this.#onPointer(e as PointerEvent), { signal });
    }
    video.addEventListener("wheel", (e) => this.#onWheel(e), { signal, passive: false });
    for (const type of ["keydown", "keyup"] as const) {
      video.addEventListener(type, (e) => this.#onKey(e), { signal });
    }
    // Menus, scrolling with the middle button, going back, dragging the image.
    for (const type of ["contextmenu", "mousedown", "mouseup", "auxclick", "dragstart"] as const) {
      video.addEventListener(type, (e) => e.preventDefault(), { signal });
    }

    const release = () => this.#releaseAll();
    video.addEventListener("pointercancel", release, { signal });
    video.addEventListener("blur", release, { signal });
    window.addEventListener("blur", release, { signal });
    document.addEventListener("visibilitychange", () => document.hidden && release(), { signal });
  }

  #onPointer(e: PointerEvent): void {
    if (e.type === "pointerdown") this.#video.focus({ preventScroll: true });
    if (e.button === -1) this.#onMove(e);
    else this.#onButton(e);
  }

  #onButton(e: PointerEvent): void {
    const bit = BUTTON_BITS[e.button];
    if (bit === undefined) return;
    const down = (e.buttons & bit) !== 0;
    const position = this.#position(e);
    if (down === this.#buttons.has(e.button)) return;
    if (down) {
      if (!position) return;
      this.#buttons.add(e.button);
      // To hear of its end wherever it is.
      this.#video.setPointerCapture(e.pointerId);
    } else {
      this.#buttons.delete(e.button);
    }
    this.#sendAt(position, { type: "mouseButton", button: e.button, down });
  }

  #onMove(e: PointerEvent): void {
    if (!this.#hasFocus() && this.#buttons.size === 0) return;
    const position = this.#position(e);
    if (!position) return;
    this.#waiting = position;
    if (this.#turn === undefined) this.#sendWaiting();
  }

  #sendWaiting(): void {
    this.#turn = undefined;
    const position = this.#waiting;
    this.#waiting = undefined;
    // The browser says again in each frame what it has already said.
    if (!position || (position.x === this.#sent?.x && position.y === this.#sent.y)) return;
    this.#sent = position;
    this.#send("pointer", { type: "mouseMove", ...position });
    this.#turn = setTimeout(() => this.#sendWaiting(), MOVE_INTERVAL_MS);
  }

  #onWheel(event: WheelEvent): void {
    if (!this.#hasFocus()) return;
    event.preventDefault();
    // Not in the standard, but in the units of Windows, whatever the settings of
    // this PC say about how much a notch scrolls.
    const { wheelDeltaX, wheelDeltaY } = event as WheelEvent & Record<string, number>;
    const dx = toWheelUnits(-wheelDeltaX!);
    const dy = toWheelUnits(wheelDeltaY!);
    const position = this.#position(event);
    if (position && (dx !== 0 || dy !== 0)) this.#sendAt(position, { type: "wheel", dx, dy });
  }

  #onKey(e: KeyboardEvent): void {
    const key = toScancode(e.code);
    if (!key) return;
    e.preventDefault();
    const down = e.type === "keydown";
    // Windows makes up a Ctrl before each AltGr. The client PC does the same if
    // its layout has an AltGr, and otherwise Ctrl+Alt would be something else.
    if (down && e.key === "AltGraph") {
      this.key({ scancode: 0x1d, extended: false, down: false, repeat: false });
    }
    // Of this one the browser only hears that it is lifted.
    if (!down && e.code === "PrintScreen") this.key({ ...key, down: true, repeat: false });
    this.key({ ...key, down, repeat: e.repeat });
  }

  #hasFocus(): boolean {
    return document.activeElement === this.#video && document.hasFocus();
  }

  /** `null` outside of the image, except while a button is down: then it is the
   * nearest point of its edge. */
  #position(e: Point): Position | null {
    const { videoWidth, videoHeight } = this.#video;
    const area = imageArea(this.#video.getBoundingClientRect(), videoWidth, videoHeight);
    // From the first pixel to the last one: the edges of the other screen can
    // be reached, whatever the size of the image here.
    const pixel = 1 / devicePixelRatio;
    area.width -= pixel;
    area.height -= pixel;
    // The image may begin or end in the middle of a pixel.
    return place(e, area, this.#buttons.size > 0 ? Infinity : pixel);
  }

  /** The position goes in the same channel, as the movements may arrive later or
   * never. Without an image there is none, and a button has to be lifted anyway. */
  #sendAt(position: Position | null, event: InputEvent): void {
    if (position) {
      this.#waiting = undefined;
      this.#sent = position;
      this.#send("input", { type: "mouseMove", ...position });
    }
    this.#send("input", event);
  }

  #releaseAll(): void {
    this.#waiting = undefined;
    this.#keys.clear();
    this.#buttons.clear();
    this.#send("input", { type: "releaseAll" });
  }

  #send(channel: "pointer" | "input", event: InputEvent): void {
    this.#peer.send(channel, new TextEncoder().encode(JSON.stringify(event)));
  }
}

/**
 * Where a point of the page is on an image of `w` x `h`, which fills the `<video>`
 * keeping its proportions. `null` on the black bands and outside.
 */
export function toRemote(e: Point, video: DOMRect, w: number, h: number): Position | null {
  return place(e, imageArea(video, w, h), 0);
}

function imageArea(video: Area, w: number, h: number): Area {
  const isWider = video.width * h > video.height * w;
  const width = isWider ? (video.height * w) / h : video.width;
  const height = isWider ? video.height : (video.width * h) / w;
  return {
    left: video.left + (video.width - width) / 2,
    top: video.top + (video.height - height) / 2,
    width,
    height,
  };
}

/** Up to `margin` outside of the area it is its nearest point. */
function place(e: Point, area: Area, margin: number): Position | null {
  const x = along(e.clientX - area.left, area.width, margin);
  const y = along(e.clientY - area.top, area.height, margin);
  return x === null || y === null ? null : { x, y };
}

function along(at: number, length: number, margin: number): number | null {
  // Also if there is no image yet, whose size is not a number.
  if (!(length > 0) || at < -margin || at > length + margin) return null;
  return Math.round((Math.min(Math.max(at, 0), length) / length) * 65535);
}

/** What fits in the message. */
function toWheelUnits(delta: number): number {
  return Math.round(Math.min(Math.max(delta, -32768), 32767));
}

/**
 * The scancode of a physical key, whatever is written on it, as the messages of
 * Windows say it. `null` for those that a keyboard of 105 keys does not have.
 */
export function toScancode(code: string): PhysicalKey | null {
  return SCANCODES.get(code) ?? null;
}

/** From the first scancode on, one after the other. */
const IN_A_ROW: [first: number, codes: string][] = [
  [0x01, "Escape Digit1 Digit2 Digit3 Digit4 Digit5 Digit6 Digit7 Digit8 Digit9 Digit0 Minus Equal"],
  [0x0e, "Backspace Tab KeyQ KeyW KeyE KeyR KeyT KeyY KeyU KeyI KeyO KeyP BracketLeft BracketRight"],
  [0x1c, "Enter ControlLeft KeyA KeyS KeyD KeyF KeyG KeyH KeyJ KeyK KeyL Semicolon Quote Backquote"],
  [0x2a, "ShiftLeft Backslash KeyZ KeyX KeyC KeyV KeyB KeyN KeyM Comma Period Slash ShiftRight"],
  [0x37, "NumpadMultiply AltLeft Space CapsLock F1 F2 F3 F4 F5 F6 F7 F8 F9 F10"],
  // Pause is here, and not NumLock: that is how Windows tells them apart.
  [0x45, "Pause ScrollLock Numpad7 Numpad8 Numpad9 NumpadSubtract Numpad4 Numpad5 Numpad6"],
  [0x4e, "NumpadAdd Numpad1 Numpad2 Numpad3 Numpad0 NumpadDecimal"],
  [0x56, "IntlBackslash F11 F12"],
  [0x73, "IntlRo"],
  [0x7d, "IntlYen"],
];

const EXTENDED: [first: number, codes: string][] = [
  [0x1c, "NumpadEnter ControlRight"],
  [0x35, "NumpadDivide"],
  [0x37, "PrintScreen AltRight"],
  [0x45, "NumLock"],
  [0x47, "Home ArrowUp PageUp"],
  [0x4b, "ArrowLeft"],
  [0x4d, "ArrowRight"],
  [0x4f, "End ArrowDown PageDown Insert Delete"],
  [0x5b, "MetaLeft MetaRight ContextMenu"],
];

const SCANCODES = new Map([...scancodes(IN_A_ROW, false), ...scancodes(EXTENDED, true)]);

function scancodes(rows: typeof IN_A_ROW, extended: boolean): [string, PhysicalKey][] {
  return rows.flatMap(([first, codes]) =>
    codes.split(" ").map((code, i): [string, PhysicalKey] => [code, { scancode: first + i, extended }]),
  );
}
