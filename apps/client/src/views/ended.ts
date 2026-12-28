import type { View } from "../actions";
import { button, element } from "../dom";
import es from "../i18n/es.json";
import type { EndedState } from "../state";

export const endedView: View<EndedState> = ({ reason }, actions) => {
  const view = element("section", "ended", element("h1", "", es.ended.reason[reason]));
  if (reason === "security") {
    // Nothing here invites to try again at once.
    view.append(button(es.ended.back, "goBack", "", () => actions.goBack()));
  } else if (reason !== "broken") {
    view.append(button(es.code.new, "newCode", "primary", () => actions.newCode()));
  }
  return view;
};
