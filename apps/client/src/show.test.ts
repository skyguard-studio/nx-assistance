// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Actions } from "./actions";
import es from "./i18n/es.json";
import { shower } from "./show";
import type { ClientState, Reason } from "./state";

const place = document.createElement("main");
const actions = {
  newCode: vi.fn(),
  goBack: vi.fn(),
  accept: vi.fn(),
  reject: vi.fn(),
  finish: vi.fn(),
  expired: vi.fn(),
} satisfies Actions;
let show: (state: ClientState) => void;

const button = (text: string) =>
  [...place.querySelectorAll("button")].find((b) => b.textContent === text)!;
const buttons = () => [...place.querySelectorAll("button")].map((b) => b.textContent);
const boxes = () => [...place.querySelectorAll("input")];

function minimised(so: boolean) {
  Object.defineProperty(document, "visibilityState", {
    value: so ? "hidden" : "visible",
    configurable: true,
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  document.body.replaceChildren(place);
  minimised(false);
  show = shower(place, actions);
});
afterEach(() => vi.useRealTimers());

describe("the code", () => {
  const code = (seconds: number): ClientState => ({
    view: "code",
    status: "shown",
    groups: ["4821", "9035", "1167"],
    until: performance.now() + seconds * 1000,
  });

  it("is read digit by digit", () => {
    show(code(600));
    expect(place.querySelector(".digits")!.ariaHidden).toBe("true");
    expect(place.querySelector(".spoken")!.textContent).toBe("4 8 2 1, 9 0 3 5, 1 1 6 7");
  });

  it("counts down to its end, even if the page was stopped", () => {
    show(code(582));
    const countdown = place.querySelector(".countdown")!;
    expect(countdown.textContent).toBe("Vence en 9:42");
    expect(countdown.ariaLive).toBe("off");
    vi.advanceTimersByTime(1000);
    expect(countdown.textContent).toBe("Vence en 9:41");
    // No timer ran meanwhile.
    vi.spyOn(performance, "now").mockReturnValue(performance.now() + 9 * 60_000);
    vi.advanceTimersByTime(250);
    expect(countdown.textContent).toBe("Vence en 0:41");
    expect(actions.expired).not.toHaveBeenCalled();
    vi.spyOn(performance, "now").mockReturnValue(performance.now() + 3_600_000);
    vi.advanceTimersByTime(250);
    expect(actions.expired).toHaveBeenCalled();
    vi.restoreAllMocks();
  });

  it("is not drawn once its time is over", () => {
    show(code(0));
    expect(place.textContent).toBe(es.code.expired + es.code.new);
    expect(actions.expired).not.toHaveBeenCalled();
  });

  it("is gone with its view, and so is its countdown", () => {
    show(code(1));
    show({ view: "code", status: "expired" });
    expect(place.textContent).toBe(es.code.expired + es.code.new);
    vi.advanceTimersByTime(5000);
    expect(actions.expired).not.toHaveBeenCalled();
    button(es.code.new).click();
    expect(actions.newCode).toHaveBeenCalledOnce();
  });
});

describe("a request", () => {
  const asked = (request = 7, technician: string | null = "Ana"): ClientState => ({
    view: "consent",
    request,
    technician,
  });

  it("says who, and that nobody has verified the name", () => {
    show(asked());
    expect(place.querySelector("h1")!.textContent).toBe("Ana quiere conectarse a tu PC");
    expect(place.textContent).toContain(es.consent.unverified);
    show(asked(8, null));
    expect(place.querySelector("h1")!.textContent).toBe("Un técnico quiere conectarse a tu PC");
  });

  it("shows the name as text", () => {
    show(asked(7, "<img src=x onerror=alert(1)>"));
    expect(place.querySelector("img")).toBeNull();
    expect(place.querySelector("bdi")!.textContent).toBe("<img src=x onerror=alert(1)>");
  });

  it("lets take away the control, but not the screen", () => {
    show(asked());
    vi.advanceTimersByTime(1000);
    const [view, control] = boxes();
    expect([view!.checked, control!.checked]).toEqual([true, true]);
    view!.click();
    control!.click();
    expect([view!.checked, control!.checked]).toEqual([true, false]);
    button(es.consent.accept).click();
    expect(actions.accept).toHaveBeenCalledExactlyOnceWith(7, false);
  });

  it("cannot be accepted at once, nor with a key on its way", () => {
    show(asked());
    const accept = button(es.consent.accept);
    expect(place.contains(document.activeElement)).toBe(false);
    vi.advanceTimersByTime(999);
    accept.click();
    expect(actions.accept).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(accept.disabled).toBe(false);
    expect(place.contains(document.activeElement)).toBe(false);

    // Another one starts again.
    accept.focus();
    show(asked(8));
    expect(button(es.consent.accept).disabled).toBe(true);
    expect(place.contains(document.activeElement)).toBe(false);
  });

  it("only counts the time that it is in sight", () => {
    minimised(true);
    show(asked());
    vi.advanceTimersByTime(60_000);
    const accept = button(es.consent.accept);
    expect(accept.disabled).toBe(true);
    minimised(false);
    vi.advanceTimersByTime(999);
    expect(accept.disabled).toBe(true);
    vi.advanceTimersByTime(1);
    expect(accept.disabled).toBe(false);
    minimised(true);
    expect(accept.disabled).toBe(true);
  });

  it("can be rejected at any moment", () => {
    show(asked());
    button(es.consent.reject).click();
    expect(actions.reject).toHaveBeenCalledExactlyOnceWith(7);
  });
});

describe("a session", () => {
  const active = (phase: "connecting" | "connected", control: boolean): ClientState => ({
    view: "active",
    phase,
    technician: "Ana",
    control,
  });

  it("says with whom and what they can do", () => {
    show(active("connecting", true));
    expect(place.querySelector("h1")!.textContent).toBe("Conectando con Ana…");
    show(active("connected", true));
    expect(place.querySelector("h1")!.textContent).toBe("Ana está conectado");
    expect(place.textContent).toContain(es.active.control);
    show(active("connected", false));
    expect(place.textContent).toContain(es.active.viewOnly);
  });

  it("says that it was cut, and can be finished then too", () => {
    show({ view: "active", phase: "reconnecting", technician: "Ana" });
    expect(place.querySelector("h1")!.textContent).toBe(
      "Se cortó la conexión con Ana. Reintentando…",
    );
    // It is not so now.
    expect(place.textContent).not.toContain("pantalla");
    button(es.active.finish).click();
    expect(actions.finish).toHaveBeenCalledOnce();
  });

  it("is finished once", () => {
    show(active("connecting", true));
    button(es.active.finish).focus();
    show(active("connected", true));
    const finish = button(es.active.finish);
    // Whoever uses the keyboard does not lose it.
    expect(document.activeElement).toBe(finish);
    finish.click();
    finish.click();
    expect(actions.finish).toHaveBeenCalledOnce();
    show({ view: "active", phase: "finishing" });
    expect(place.textContent).toBe(es.active.finishing);
    expect(buttons()).toEqual([]);
  });
});

it("every ending says why, and only a safe one offers another code", () => {
  for (const reason of Object.keys(es.ended.reason) as Reason[]) {
    show({ view: "ended", reason });
    expect(place.querySelector("h1")!.textContent).toBe(es.ended.reason[reason]);
    const expected = { security: [es.ended.back], broken: [] }[reason as string] ?? [es.code.new];
    expect(buttons(), reason).toEqual(expected);
  }
  show({ view: "ended", reason: "security" });
  button(es.ended.back).click();
  expect(actions.goBack).toHaveBeenCalledOnce();
  expect(actions.newCode).not.toHaveBeenCalled();
});
