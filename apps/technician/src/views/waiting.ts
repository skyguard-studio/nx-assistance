import type { Actions, View } from "../actions";
import { button, element, write } from "../dom";
import es from "../i18n/es.json";
import type { WaitingState } from "../state";

export function waitingView(actions: Actions): View<WaitingState> {
  const title = element("h1", "");
  title.ariaLive = "polite";
  const hint = element("p", "hint");
  const cancel = button(es.waiting.cancel, "", () => actions.finish());
  return {
    root: element("section", "waiting", element("div", "spinner"), title, hint, cancel),
    update: ({ phase }) => {
      write(title, es.waiting[phase]);
      write(hint, phase === "consent" ? es.waiting.consentHint : "");
    },
    arrive: () => cancel.focus(),
  };
}
