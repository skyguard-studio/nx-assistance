import type { Actions, View } from "../actions";
import { button, element } from "../dom";
import es from "../i18n/es.json";
import type { CodeState } from "../state";

export const codeView: View<CodeState> = (state, actions, gone) => {
  switch (state.status) {
    case "shown": {
      const left = secondsLeft(state.until);
      // Otherwise it would be on the screen until somebody looked at the time.
      return left > 0 ? shown(state, left, actions, gone) : over("expired", actions);
    }
    case "preparing":
      return element("section", "card", element("h1", "", es.code.preparing));
    case "noServer":
      return element("section", "card", element("h1", "", es.code.noServer));
    case "expired":
    case "invalidated":
      return over(state.status, actions);
    case "none":
      return element("section", "card", again(actions));
  }
};

const over = (how: "expired" | "invalidated", actions: Actions) =>
  element("section", "card", element("h1", "", es.code[how]), again(actions));

const again = (actions: Actions) =>
  button(es.code.new, "newCode", "primary", () => actions.newCode());

function shown(
  { groups, until }: Extract<CodeState, { status: "shown" }>,
  left: number,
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
  const tell = (left: number) => {
    const text = es.code.expires.replace("{tiempo}", clock(left));
    if (countdown.textContent !== text) countdown.textContent = text;
  };
  tell(left);
  const timer = setInterval(() => {
    const left = secondsLeft(until);
    if (left > 0) tell(left);
    else actions.expired();
  }, 250);
  gone.addEventListener("abort", () => clearInterval(timer));

  return element(
    "section",
    "",
    element(
      "div",
      "card",
      element("h1", "", es.code.title),
      digits,
      spoken,
      element(
        "div",
        "row",
        countdown,
        button(es.code.new, "newCode", "", () => actions.newCode()),
      ),
    ),
    element("p", "warning", es.code.warning),
  );
}

/** From when it ends, so that nothing that stops the page makes it wrong. */
function secondsLeft(until: number): number {
  return Math.ceil((until - performance.now()) / 1000);
}

function clock(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
