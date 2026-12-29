import { Channel, invoke } from "@tauri-apps/api/core";
import type { Problem } from "./state";

export type HookedKey = { scancode: number; extended: boolean; down: boolean; repeat: boolean };

/** The same as `PageEvent` in `src-tauri/src/page.rs`. None has an SDP. */
export type RustEvent =
  | { type: "ended"; reason: Problem }
  | ({ type: "key" } & HookedKey)
  /** The person closes the window: finish the session, and say `closed`. */
  | { type: "closing" };

/** The other half of the program, which has the key, the server and what makes
 * the connection safe. It decides whether what this one asks for makes sense. */
export const rust = {
  /** From now on this page is the one that counts, and nothing is going on. */
  watch(hear: (event: RustEvent) => void): void {
    const events = new Channel<RustEvent>();
    events.onmessage = hear;
    void invoke("watch", { events });
  },
  hasKey: () => invoke<boolean>("has_key"),
  /** Fails with a `KeyProblem`. */
  setKey: (key: string) => invoke<void>("set_key", { key }),
  /** The relays to use, once there is a place beside the client's PC. Fails with
   * a `Problem`. */
  connect: (code: string) => invoke<RTCIceServer[]>("connect", { code }),
  /** What the client's PC answers, already verified. Fails with a `Problem`. */
  sendOffer: (sdp: string) => invoke<{ sdp: string; control: boolean }>("send_offer", { sdp }),
  connected: () => void invoke("connected"),
  /** The connection was lost: there may be other offers, for 30 s. */
  lost: () => void invoke("lost"),
  /** Whether what the technician types is for the client's PC: then also what
   * Windows would take for itself. */
  imageFocus: (hasIt: boolean) => void invoke("image_focus", { hasIt }),
  /** Leaves the client's PC, whatever was going on. `lost` if it is because there
   * is no connection to it, which is not the same for whoever is there. */
  finish: (why: { lost: boolean }) => void invoke("finish", why),
  closed: () => void invoke("closed"),
};

export type Rust = typeof rust;
