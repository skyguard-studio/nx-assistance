/**
 * What the main window shows, from what the Rust side tells.
 *
 * Rust is in charge: it remembers, and each event has all that its view needs.
 * So a page that has just been loaded only has to hear the last one.
 */

/** The same as `PageEvent` in `src-tauri/src/page.rs`. */
export type AgentEvent =
  /** This build has no server to ask for a code. */
  | { type: "noServer" }
  /** There will be a code as soon as the server gives one. */
  | { type: "preparing" }
  | { type: "code"; display: string; expiresInMs: number }
  | { type: "codeExpired" }
  | { type: "codeInvalidated" }
  /** There is none until the person asks for one. */
  | { type: "noCode" }
  /** Nobody has verified the name, which may be empty. */
  | { type: "consentRequested"; request: number; technician: string }
  | { type: "connecting"; technician: string; control: boolean }
  | { type: "started"; technician: string; control: boolean }
  /** The connection was cut, and the technician may come back without asking. */
  | { type: "reconnecting"; technician: string }
  | { type: "finishing" }
  | { type: "ended"; reason: Reason }
  | { type: "serverUnreachable" };

export type Reason =
  | "clientFinished"
  | "technicianFinished"
  | "timedOut"
  | "connectionLost"
  | "security"
  | "screenUnavailable"
  | "inputUnavailable"
  | "noticeUnavailable"
  | "broken";

export type CodeState =
  | { view: "code"; status: "shown"; groups: string[]; until: number }
  | { view: "code"; status: "preparing" | "expired" | "invalidated" | "none" | "noServer" };
export type ConsentState = { view: "consent"; request: number; technician: string | null };
export type ActiveState =
  | {
      view: "active";
      phase: "connecting" | "connected";
      technician: string | null;
      control: boolean;
    }
  | { view: "active"; phase: "reconnecting"; technician: string | null }
  | { view: "active"; phase: "finishing" };
export type EndedState = { view: "ended"; reason: Reason };
export type OfflineState = { view: "offline" };
export type ClientState = CodeState | ConsentState | ActiveState | EndedState | OfflineState;

export const initial: ClientState = { view: "code", status: "preparing" };

/** `now` is that of `performance.now()`, for the end of the code. */
export function reduce(state: ClientState, event: AgentEvent, now: number): ClientState {
  switch (event.type) {
    case "noServer":
    case "preparing":
      return { view: "code", status: event.type };
    case "code":
      return {
        view: "code",
        status: "shown",
        groups: event.display.split(" "),
        until: now + event.expiresInMs,
      };
    case "codeExpired":
      return { view: "code", status: "expired" };
    case "codeInvalidated":
      return { view: "code", status: "invalidated" };
    case "noCode":
      return { view: "code", status: "none" };
    case "consentRequested":
      return { view: "consent", request: event.request, technician: named(event.technician) };
    case "connecting":
    case "started":
      return {
        view: "active",
        phase: event.type === "started" ? "connected" : "connecting",
        technician: named(event.technician),
        control: event.control,
      };
    case "reconnecting":
      return { view: "active", phase: event.type, technician: named(event.technician) };
    case "finishing":
      return { view: "active", phase: "finishing" };
    case "ended":
      return { view: "ended", reason: event.reason };
    case "serverUnreachable":
      return { view: "offline" };
    default:
      event satisfies never;
      return state;
  }
}

function named(technician: string): string | null {
  return technician.trim() || null;
}
