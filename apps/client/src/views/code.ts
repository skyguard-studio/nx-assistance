import type { Actions, View } from "../actions";
import { button, element } from "../dom";
import es from "../i18n/es.json";
import type { CodeState } from "../state";

export const codeView: View<CodeState> = (state, actions, gone) => {
  switch (state.status) {
    case "shown":
      return shown(state, actions, gone);
    case "preparing":
      return element("section", "code", element("h1", "", es.code.preparing));
    case "noServer":
      return element("section", "code", element("h1", "", es.code.noServer));
    case "expired":
    case "invalidated":
      return element("section", "code", element("h1", "", es.code[state.status]), again(actions));
    case "none":
      return element("section", "code", again(actions));
  }
};

const again = (actions: Actions) =>
  button(es.code.new, "newCode", "primary", () => actions.newCode());

function shown(
  { groups, until }: Extract<CodeState, { status: "shown" }>,
  actions: Actions,
  gone: AbortSignal,
): HTMLElement {
  const digits = element("p", "digits", ...groups.map((group) => element("span", "", group)));
  digits.ariaHidden = "true";
  // Digit by digit, with a pause between groups.
  const spoken = element("p", "spoken", groups.map((group) => [...group].join(" ")).join(", "));

  const countdown = element("p", "countdown");
  countdown.role = "timer";
  // It would be read every second.
  countdown.ariaLive = "off";
  const tick = () => {
    // From when it ends, so that nothing that stops the page makes it wrong.
    const left = Math.ceil((until - performance.now()) / 1000);
    if (left <= 0) return actions.expired();
    const text = es.code.expires.replace("{tiempo}", clock(left));
    if (countdown.textContent !== text) countdown.textContent = text;
  };
  const timer = setInterval(tick, 250);
  gone.addEventListener("abort", () => clearInterval(timer));

  const view = element(
    "section",
    "code",
    element("h1", "", es.code.title),
    digits,
    spoken,
    element(
      "div",
      "row",
      countdown,
      button(es.code.new, "newCode", "", () => actions.newCode()),
    ),
    element("p", "warning", es.code.warning),
  );
  tick();
  return view;
}

function clock(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
