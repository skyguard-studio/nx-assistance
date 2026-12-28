import type { View } from "../actions";
import { button, element, withName } from "../dom";
import es from "../i18n/es.json";
import type { ActiveState } from "../state";

export const activeView: View<ActiveState> = (state, actions) => {
  if (state.phase === "finishing") {
    return element("section", "active", element("h1", "", es.active.finishing));
  }
  const connected = state.phase === "connected";
  const finish = button(es.active.finish, "finish", "stop", () => {
    finish.disabled = true;
    actions.finish();
  });
  const view = element(
    "section",
    connected ? "active connected" : "active",
    element("h1", "", ...withName(es.active[state.phase], state.technician)),
  );
  if (connected) {
    view.append(element("p", "", state.control ? es.active.control : es.active.viewOnly));
  }
  view.append(finish);
  return view;
};
