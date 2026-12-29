import type { Problem } from "./state";

/** The most that a message may have: what `nx-protocol` says. */
const MAX_MESSAGE_BYTES = 16 * 1024;
/** More than any that ours needs, even with a cursor that never stops. */
const MAX_PER_SECOND = 500;

/** Why the client's PC may say that it ends. */
const ENDINGS: Readonly<Record<string, Problem>> = {
  clientFinished: "clientFinished",
  screenUnavailable: "screenUnavailable",
  inputUnavailable: "inputUnavailable",
  connectionLost: "connectionLost",
  technicianFinished: "connectionLost",
  rejected: "rejected",
  security: "security",
};

export type ControlNews =
  | { type: "notice"; notice: "screenProtected" | "inputRefused"; on: boolean }
  | { type: "encoder"; bySoftware: boolean }
  | { type: "end"; reason: Problem };

/**
 * What a control message says, apart from the cursor. `null` if it is about
 * something else, or not as it should: the client's PC may be hostile.
 */
export function decodeControl(data: Uint8Array): ControlNews | null {
  if (data.length > MAX_MESSAGE_BYTES) return null;
  try {
    const message: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(data));
    if (typeof message !== "object" || message === null) return null;
    const { type, protected: isProtected, refused, hardware, reason } = message as Record<string, unknown>;
    switch (type) {
      case "screenProtected":
        return typeof isProtected === "boolean"
          ? { type: "notice", notice: type, on: isProtected }
          : null;
      case "inputRefused":
        return typeof refused === "boolean" ? { type: "notice", notice: type, on: refused } : null;
      case "stats":
        return typeof hardware === "boolean" ? { type: "encoder", bySoftware: !hardware } : null;
      case "end":
        return typeof reason === "string" && Object.hasOwn(ENDINGS, reason)
          ? { type: "end", reason: ENDINGS[reason]! }
          : null;
      default:
        return null;
    }
  } catch {
    return null;
  }
}

/** Says whether there is time for one more message, so that a client's PC that
 * sends without end does not leave the page without time for anything else. */
export function budget(now: () => number = () => performance.now()): () => boolean {
  let since = -Infinity;
  let spent = 0;
  return () => {
    if (now() - since >= 1000) {
      since = now();
      spent = 0;
    }
    return ++spent <= MAX_PER_SECOND;
  };
}

export const TECHNICIAN_FINISHED = new TextEncoder().encode(
  JSON.stringify({ type: "end", reason: "technicianFinished" }),
);
