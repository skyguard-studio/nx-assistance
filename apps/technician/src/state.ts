/** What the window shows, from what happens. It has neither the code, nor the
 * key, nor an SDP: they only pass through. */

/** The same as `Problem` in `src-tauri/src/page.rs`. */
export type Problem =
  | "malformedCode"
  | "badCode"
  | "wrongCode"
  | "busy"
  | "rateLimited"
  | "unauthorized"
  | "version"
  | "noService"
  | "rejected"
  | "codeGone"
  | "clientFinished"
  | "connectionLost"
  | "security"
  | "screenUnavailable"
  | "inputUnavailable"
  /** The technician left. There is nothing to tell. */
  | "cancelled"
  /** The page asked for something that made no sense. */
  | "refused";
/** Those with a text. */
export type Told = Exclude<Problem, "cancelled" | "refused">;
export type KeyProblem = "invalid" | "notSaved";
export type Figures = { rttMs: number; fps: number; relayed: boolean };
/** What the technician has to know while the session goes on. */
export type Notice = "screenProtected" | "inputRefused" | "imageFailed";

export type KeyState = {
  view: "key";
  problem: KeyProblem | "unauthorized" | null;
  /** Whether there is one to go back to. */
  known: boolean;
};
export type CodeState = { view: "code"; problem: Told | null };
export type WaitingState = { view: "waiting"; phase: "joining" | "consent" | "connecting" };
export type SessionState = {
  view: "session";
  control: boolean;
  figures: Figures | null;
  /** The client's PC encodes the image without its graphics card. */
  bySoftware: boolean;
  notices: Notice[];
  /** The connection was cut, and there is no image until there is another one. */
  reconnecting: boolean;
  finishing: boolean;
};
export type SecurityState = { view: "security" };
export type State = KeyState | CodeState | WaitingState | SessionState | SecurityState;

export type Event =
  /** The program has just been opened. */
  | { type: "opened"; hasKey: boolean }
  | { type: "changeKey" }
  | { type: "keepKey" }
  | { type: "keySaved" }
  | { type: "keyNotSaved"; problem: KeyProblem }
  /** The technician has written a code. */
  | { type: "codeSent" }
  /** There is a place beside the client's PC, and a key that both share. */
  | { type: "joined" }
  | { type: "accepted" }
  /** Also when it comes back. */
  | { type: "connected"; control: boolean }
  | { type: "reconnecting" }
  | { type: "figures"; figures: Figures }
  | { type: "encoder"; bySoftware: boolean }
  | { type: "notice"; notice: Notice; on: boolean }
  | { type: "finishing" }
  | { type: "ended"; reason: Problem }
  | { type: "goBack" };

export const initial: State = { view: "code", problem: null };

/** Gives back the same state when there is nothing new to show. */
export function reduce(state: State, event: Event): State {
  switch (event.type) {
    case "opened":
      return event.hasKey ? initial : { view: "key", problem: null, known: false };
    case "changeKey":
      return state.view === "code" ? { view: "key", problem: null, known: true } : state;
    case "keepKey":
      return state.view === "key" && state.known ? initial : state;
    case "keySaved":
      return state.view === "key" ? initial : state;
    case "keyNotSaved":
      return state.view === "key" ? { ...state, problem: event.problem } : state;
    case "codeSent":
      return state.view === "code" ? { view: "waiting", phase: "joining" } : state;
    case "joined":
      return state.view === "waiting" ? { view: "waiting", phase: "consent" } : state;
    case "accepted":
      return state.view === "waiting" ? { view: "waiting", phase: "connecting" } : state;
    case "connected":
      if (state.view === "session") return { ...state, reconnecting: false };
      return state.view === "waiting"
        ? {
            view: "session",
            control: event.control,
            figures: null,
            bySoftware: false,
            notices: [],
            reconnecting: false,
            finishing: false,
          }
        : state;
    case "reconnecting":
      return state.view === "session"
        ? { ...state, figures: null, bySoftware: false, notices: [], reconnecting: true }
        : state;
    case "figures":
      return state.view === "session" ? { ...state, figures: event.figures } : state;
    case "encoder":
      return state.view === "session" && state.bySoftware !== event.bySoftware
        ? { ...state, bySoftware: event.bySoftware }
        : state;
    case "notice":
      return state.view === "session" ? withNotice(state, event.notice, event.on) : state;
    case "finishing":
      return state.view === "session" ? { ...state, finishing: true } : state;
    case "ended":
      return state.view === "waiting" || state.view === "session" ? ended(event.reason) : state;
    case "goBack":
      return state.view === "security" ? initial : state;
    default:
      event satisfies never;
      return state;
  }
}

function withNotice(state: SessionState, notice: Notice, on: boolean): SessionState {
  if (state.notices.includes(notice) === on) return state;
  const others = state.notices.filter((other) => other !== notice);
  return { ...state, notices: on ? [...others, notice] : others };
}

function ended(reason: Problem): State {
  switch (reason) {
    case "cancelled":
      return initial;
    case "refused":
      return { view: "code", problem: "connectionLost" };
    case "unauthorized":
      return { view: "key", problem: reason, known: true };
    case "security":
      return { view: "security" };
    default:
      return { view: "code", problem: reason };
  }
}
