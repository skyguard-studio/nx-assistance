// @vitest-environment happy-dom
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Actions } from "./actions";
import es from "./i18n/es.json";
import { shower } from "./show";
import type { Notice, SessionState, State, Told } from "./state";

const place = document.createElement("main");
const screen = document.createElement("video");
const actions = {
  connect: vi.fn(),
  finish: vi.fn(),
  saveKey: vi.fn(),
  changeKey: vi.fn(),
  keepKey: vi.fn(),
  goBack: vi.fn(),
} satisfies Actions;
let show: (state: State) => void;

const button = (text: string) =>
  [...place.querySelectorAll("button")].find((b) => b.textContent === text);
const field = () => place.querySelector("input")!;
const submit = () => place.querySelector("form")!.requestSubmit();
const write = (text: string) => {
  field().value = text;
  field().dispatchEvent(new Event("input"));
};

beforeEach(() => {
  vi.clearAllMocks();
  document.body.replaceChildren(place);
  show = shower(place, actions, () => screen);
});

describe("the code", () => {
  it("is written in groups of four, and nothing of it is lost", () => {
    show({ view: "code", problem: null });
    expect(document.activeElement).toBe(field());
    for (const [written, seen] of [
      ["48219", "4821 9"],
      ["482190351167", "4821 9035 1167"],
      ["4821-9035-1167", "4821 9035 1167"],
      ["4821903511678", "4821 9035 1167 8"],
      ["4821 90a", "4821 90a"],
    ] as const) {
      write(written);
      expect(field().value).toBe(seen);
    }
  });

  it("is on the screen only until it is used", () => {
    show({ view: "code", problem: null });
    write("4821 9035 1167");
    submit();
    expect(actions.connect).toHaveBeenCalledExactlyOnceWith("4821 9035 1167");
    expect(field().value).toBe("");
    show({ view: "waiting", phase: "joining" });
    show({ view: "code", problem: "busy" });
    expect(field().value).toBe("");
    expect(document.activeElement).toBe(field());
  });

  it.each([
    ["malformedCode", "El código tiene 12 números. Escribilo de nuevo."],
    ["badCode", "Ese código no existe o ya venció. Pedile uno nuevo al cliente."],
    [
      "wrongCode",
      "El código no es correcto. Pedile al cliente que te lo repita: después de tres errores deja de servir.",
    ],
    ["busy", "Otro técnico ya está usando ese código."],
    ["rateLimited", "Hubo demasiados intentos. Esperá unos minutos y volvé a probar."],
    ["version", "Esta versión de NX Assistance no es compatible. Actualizala."],
    ["noService", "No se pudo conectar con el servicio. Revisá tu internet."],
    [
      "rejected",
      "El cliente no aceptó la conexión. Pedile un código nuevo para volver a intentar.",
    ],
    [
      "codeGone",
      "El código dejó de servir o la PC del cliente se desconectó. Pedile uno nuevo.",
    ],
    ["clientFinished", "El cliente finalizó la sesión."],
    ["connectionLost", "Se perdió la conexión con la PC del cliente."],
    ["screenUnavailable", "La PC del cliente no puede mostrar su pantalla."],
    ["inputUnavailable", "La PC del cliente dejó de aceptar el mouse y el teclado."],
  ] satisfies [Told, string][])("is asked for again after %s", (problem, text) => {
    show({ view: "code", problem });
    expect(place.querySelector("[role=alert]")!.textContent).toBe(text);
    expect(document.activeElement).toBe(field());
  });

  it("is not asked for after what could be an attack", () => {
    show({ view: "security" });
    expect(place.querySelector("[role=alert]")!.textContent).toBe(
      "Cerramos la conexión porque no pudimos comprobar que fuera segura. Llamá al cliente antes de volver a intentar.",
    );
    expect(place.querySelector("input")).toBeNull();
    button("Volver")!.click();
    expect(actions.goBack).toHaveBeenCalled();
  });
});

describe("the key", () => {
  it("cannot be read, and is emptied when it is saved", () => {
    show({ view: "key", problem: "unauthorized", known: false });
    expect(place.textContent).toContain("Tu clave de técnico no es válida. Revisala.");
    expect(button("Cancelar")!.hidden).toBe(true);
    expect(field().type).toBe("password");
    field().value = "una-clave";
    submit();
    expect(actions.saveKey).toHaveBeenCalledExactlyOnceWith("una-clave");
    expect(field().value).toBe("");
    show({ view: "key", problem: "invalid", known: true });
    expect(place.textContent).toContain(es.key.invalid);
    button("Cancelar")!.click();
    expect(actions.keepKey).toHaveBeenCalled();
  });
});

it("the technician can leave while waiting, but not with a key on its way", () => {
  for (const phase of ["joining", "consent", "connecting"] as const) {
    show({ view: "waiting", phase });
    expect(place.textContent).toContain(es.waiting[phase]);
  }
  expect(document.activeElement).toBe(place.querySelector("h1"));
  button("Cancelar")!.click();
  expect(actions.finish).toHaveBeenCalled();
});

describe("the session", () => {
  const session: SessionState = {
    view: "session",
    control: true,
    figures: null,
    bySoftware: false,
    notices: [],
    reconnecting: false,
    finishing: false,
  };
  const notices = () => [...place.querySelectorAll(".notices p")].map((p) => p.textContent);

  it("has the image, and under it how it goes", () => {
    show(session);
    expect(place.contains(screen)).toBe(true);
    show({ ...session, figures: { rttMs: 34.6, fps: 29.8, relayed: false } });
    expect(place.querySelector(".bar")!.textContent).toContain("Directa35 ms30 fps");
    show({ ...session, control: false, figures: { rttMs: 80, fps: 0, relayed: true } });
    expect(place.querySelector(".bar")!.textContent).toContain("Por relé80 ms0 fps");
    expect(place.querySelector<HTMLElement>(".view-only")!.hidden).toBe(false);
    show(session);
    expect(place.querySelector<HTMLElement>(".view-only")!.hidden).toBe(true);
  });

  it("says when the client's PC encodes without its graphics card, beside the rest", () => {
    const bar = () => [...place.querySelectorAll<HTMLElement>(".bar > *")].filter((e) => !e.hidden);
    show({ ...session, control: false });
    const before = bar();
    show({ ...session, control: false, bySoftware: true });
    expect(bar().map((e) => e.textContent)).toContain("Por software");
    expect(bar().filter((e) => e.textContent !== "Por software")).toEqual(before);
    show({ ...session, control: false });
    expect(bar()).toEqual(before);
  });

  it("says what stops the technician, without touching the image", () => {
    show(session);
    screen.tabIndex = 0;
    screen.focus();
    const all: [Notice, string][] = [
      ["screenProtected", "Pantalla protegida: el cliente debe responder en su PC"],
      ["inputRefused", "Esta ventana requiere permisos de administrador"],
      ["imageFailed", es.session.notice.imageFailed],
    ];
    for (const [notice, text] of all) {
      show({ ...session, notices: [notice] });
      expect(notices()).toEqual([text]);
      // Never over the image.
      expect(screen.parentElement!.textContent).toBe("");
    }
    show(session);
    expect(notices()).toEqual([]);
    expect(document.activeElement).toBe(screen);
  });

  it("says that it was cut in the place of the image, which keeps the focus", () => {
    show({ ...session, figures: { rttMs: 34.6, fps: 29.8, relayed: false } });
    screen.tabIndex = 0;
    screen.focus();
    show({ ...session, reconnecting: true });
    const text = "Se cortó la conexión. Reintentando…";
    expect(place.querySelector(".cut")!.textContent).toBe(text);
    expect(place.querySelector<HTMLElement>(".cut")!.hidden).toBe(false);
    // What it said of the connection is not so any more.
    expect(place.querySelector(".bar")!.textContent).not.toMatch(/Directa|ms|fps/);
    expect(document.activeElement).toBe(screen);
    button("Finalizar")!.click();
    expect(actions.finish).toHaveBeenCalledOnce();
    show(session);
    expect(place.querySelector<HTMLElement>(".cut")!.hidden).toBe(true);
    expect(screen.parentElement!.textContent).toBe("");
  });

  it("is finished once", () => {
    show(session);
    button("Finalizar")!.click();
    expect(actions.finish).toHaveBeenCalledOnce();
    show({ ...session, finishing: true });
    expect(button("Finalizar")!.disabled).toBe(true);
  });
});
