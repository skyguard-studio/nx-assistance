import { describe, expect, it } from "vitest";
import es from "./i18n/es.json";
import { type AgentEvent, type ClientState, type Reason, initial, reduce } from "./state";

const NOW = 5_000;
const after = (...events: AgentEvent[]): ClientState =>
  events.reduce((state, event) => reduce(state, event, NOW), initial);

const code: AgentEvent = { type: "code", display: "4821 9035 1167", expiresInMs: 600_000 };
const asked: AgentEvent = { type: "consentRequested", request: 7, technician: "Ana" };
const connecting: AgentEvent = { type: "connecting", technician: "Ana", control: false };
const started: AgentEvent = { type: "started", technician: "Ana", control: false };

describe("each event leads to its view", () => {
  it.each<[AgentEvent, ClientState["view"]]>([
    [{ type: "noServer" }, "code"],
    [{ type: "preparing" }, "code"],
    [code, "code"],
    [{ type: "codeExpired" }, "code"],
    [{ type: "codeInvalidated" }, "code"],
    [{ type: "noCode" }, "code"],
    [asked, "consent"],
    [connecting, "active"],
    [started, "active"],
    [{ type: "reconnecting", technician: "Ana" }, "active"],
    [{ type: "finishing" }, "active"],
    [{ type: "ended", reason: "technicianFinished" }, "ended"],
    [{ type: "serverUnreachable" }, "offline"],
  ])("%o", (event, view) => {
    expect(after(event).view).toBe(view);
    // Whatever was on the screen before: a page that reloads hears only this.
    for (const before of [code, asked, started, { type: "ended", reason: "security" } as const]) {
      expect(after(before, event)).toEqual(after(event));
    }
  });
});

describe("the code", () => {
  it("has its three groups and the moment when it ends", () => {
    expect(after(code)).toEqual({
      view: "code",
      status: "shown",
      groups: ["4821", "9035", "1167"],
      until: 605_000,
    });
  });

  it.each<AgentEvent>([
    { type: "preparing" },
    { type: "codeExpired" },
    { type: "codeInvalidated" },
    { type: "noCode" },
    asked,
    started,
    { type: "ended", reason: "timedOut" },
    { type: "serverUnreachable" },
  ])("is nowhere after %o", (event) => {
    expect(JSON.stringify(after(code, event))).not.toMatch(/4821|9035|1167/);
  });

  it("is a new one after a rejection", () => {
    expect(after(code, asked, { type: "preparing" })).toEqual({ view: "code", status: "preparing" });
    expect(after(code, asked, { type: "preparing" }, code)).toEqual(after(code));
  });
});

it("a request without a name has none, not an empty one", () => {
  expect(after({ ...asked, technician: "" })).toMatchObject({ technician: null });
  expect(after({ ...asked, technician: "  " })).toMatchObject({ technician: null });
  expect(after(asked)).toEqual({ view: "consent", request: 7, technician: "Ana" });
});

it("a session that is cut may come back", () => {
  const cut: AgentEvent = { type: "reconnecting", technician: "Ana" };
  expect(after(started, cut)).toEqual({ view: "active", phase: "reconnecting", technician: "Ana" });
  expect(after(started, cut, started)).toEqual(after(started));
});

it("a session goes from connecting to connected to finishing", () => {
  expect(after(connecting)).toMatchObject({ phase: "connecting", technician: "Ana" });
  expect(after(connecting, started)).toMatchObject({ phase: "connected", control: false });
  expect(after({ ...started, control: true })).toMatchObject({ control: true });
  expect(after(started, { type: "finishing" })).toEqual({ view: "active", phase: "finishing" });
});

it("every reason to end has its text", () => {
  const reasons: Reason[] = [
    "clientFinished",
    "technicianFinished",
    "timedOut",
    "connectionLost",
    "security",
    "screenUnavailable",
    "inputUnavailable",
    "noticeUnavailable",
    "broken",
  ];
  expect(Object.keys(es.ended.reason).sort()).toEqual([...reasons].sort());
  for (const reason of reasons) {
    expect(after({ type: "ended", reason })).toEqual({ view: "ended", reason });
  }
});
