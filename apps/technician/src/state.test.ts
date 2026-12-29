import { describe, expect, it } from "vitest";
import { type Event, initial, type Problem, reduce, type State } from "./state";

const after = (...events: Event[]) => events.reduce(reduce, initial);
const connected: Event[] = [
  { type: "opened", hasKey: true },
  { type: "codeSent" },
  { type: "joined" },
  { type: "accepted" },
  { type: "connected", control: true },
];
const session: State = {
  view: "session",
  control: true,
  figures: null,
  bySoftware: false,
  notices: [],
  reconnecting: false,
  finishing: false,
};

describe("the key", () => {
  it("is asked for when there is none", () => {
    expect(after({ type: "opened", hasKey: false })).toEqual({
      view: "key",
      problem: null,
      known: false,
    });
    expect(after({ type: "opened", hasKey: true })).toEqual({ view: "code", problem: null });
  });

  it("can be changed, or not in the end", () => {
    const asked = after({ type: "changeKey" });
    expect(asked).toEqual({ view: "key", problem: null, known: true });
    expect(reduce(asked, { type: "keepKey" })).toEqual({ view: "code", problem: null });
    expect(reduce(asked, { type: "keySaved" })).toEqual({ view: "code", problem: null });
    expect(reduce(asked, { type: "keyNotSaved", problem: "invalid" })).toEqual({
      view: "key",
      problem: "invalid",
      known: true,
    });
    // There is nothing to go back to.
    const first = after({ type: "opened", hasKey: false });
    expect(reduce(first, { type: "keepKey" })).toBe(first);
  });

  it("is asked for again if the server does not take it", () => {
    expect(after({ type: "codeSent" }, { type: "ended", reason: "unauthorized" })).toEqual({
      view: "key",
      problem: "unauthorized",
      known: true,
    });
  });
});

describe("the way in", () => {
  it("goes step by step", () => {
    const seen = connected.map((_, i) => after(...connected.slice(0, i + 1)));
    expect(seen).toEqual([
      { view: "code", problem: null },
      { view: "waiting", phase: "joining" },
      { view: "waiting", phase: "consent" },
      { view: "waiting", phase: "connecting" },
      session,
    ]);
  });

  it("forgets the problem of the time before", () => {
    const failed = after({ type: "codeSent" }, { type: "ended", reason: "busy" });
    expect(failed).toEqual({ view: "code", problem: "busy" });
    expect(reduce(failed, { type: "codeSent" })).toEqual({ view: "waiting", phase: "joining" });
  });

  it("ignores what comes late", () => {
    const code = after({ type: "opened", hasKey: true });
    for (const late of [
      { type: "joined" },
      { type: "accepted" },
      { type: "connected", control: true },
      { type: "figures", figures: { rttMs: 1, fps: 1, relayed: false } },
      { type: "encoder", bySoftware: true },
      { type: "notice", notice: "inputRefused", on: true },
      { type: "reconnecting" },
      { type: "finishing" },
    ] satisfies Event[]) {
      expect(reduce(code, late), late.type).toBe(code);
    }
  });
});

describe("the session", () => {
  const now = after(...connected);

  it("has the last figures", () => {
    const figures = { rttMs: 12, fps: 30, relayed: true };
    expect(reduce(now, { type: "figures", figures })).toEqual({ ...session, figures });
  });

  it("knows how the image is encoded, which is told all the time", () => {
    const software = reduce(now, { type: "encoder", bySoftware: true });
    expect(software).toEqual({ ...session, bySoftware: true });
    expect(reduce(software, { type: "encoder", bySoftware: true })).toBe(software);
    expect(reduce(software, { type: "encoder", bySoftware: false })).toEqual(session);
  });

  it("keeps each notice until it is over", () => {
    const refused = reduce(now, { type: "notice", notice: "inputRefused", on: true });
    // The same one again changes nothing, so nothing is drawn again.
    expect(reduce(refused, { type: "notice", notice: "inputRefused", on: true })).toBe(refused);
    expect(reduce(now, { type: "notice", notice: "inputRefused", on: false })).toBe(now);
    const both = reduce(refused, { type: "notice", notice: "screenProtected", on: true });
    expect(both).toEqual({ ...session, notices: ["inputRefused", "screenProtected"] });
    expect(reduce(both, { type: "notice", notice: "inputRefused", on: false })).toEqual({
      ...session,
      notices: ["screenProtected"],
    });
  });

  it("forgets with a cut what it knew of the connection", () => {
    const cut = [
      { type: "figures", figures: { rttMs: 12, fps: 30, relayed: true } },
      { type: "encoder", bySoftware: true },
      { type: "notice", notice: "inputRefused", on: true },
      { type: "reconnecting" },
    ] satisfies Event[];
    const back = cut.reduce(reduce, now);
    expect(back).toEqual({ ...session, reconnecting: true });
    // What the client's PC says of the new one may come before.
    const told = reduce(back, { type: "notice", notice: "screenProtected", on: true });
    expect(reduce(told, { type: "connected", control: true })).toEqual({
      ...session,
      notices: ["screenProtected"],
    });
  });

  it("says that it is finishing", () => {
    expect(reduce(now, { type: "finishing" })).toEqual({ ...session, finishing: true });
  });
});

describe("the end", () => {
  const moments = connected.map((_, i) => after(...connected.slice(0, i + 1))).slice(1);

  it("leads to another code, with the reason", () => {
    for (const reason of [
      "malformedCode", "badCode", "wrongCode", "busy", "rateLimited", "version", "noService",
      "rejected", "codeGone", "clientFinished", "connectionLost", "screenUnavailable",
      "inputUnavailable",
    ] satisfies Problem[]) {
      for (const moment of moments) {
        const ended = reduce(moment, { type: "ended", reason });
        expect(ended).toEqual({ view: "code", problem: reason });
      }
    }
  });

  it("says nothing if it was the technician", () => {
    for (const moment of moments) {
      expect(reduce(moment, { type: "ended", reason: "cancelled" })).toEqual({
        view: "code",
        problem: null,
      });
    }
  });

  it("does not invite to try again if it could be an attack", () => {
    for (const moment of moments) {
      const ended = reduce(moment, { type: "ended", reason: "security" });
      expect(ended).toEqual({ view: "security" });
      expect(reduce(ended, { type: "ended", reason: "connectionLost" })).toBe(ended);
      expect(reduce(ended, { type: "goBack" })).toEqual({ view: "code", problem: null });
    }
  });

  it("is told somehow even if it should not happen", () => {
    expect(after({ type: "codeSent" }, { type: "ended", reason: "refused" })).toEqual({
      view: "code",
      problem: "connectionLost",
    });
  });
});
