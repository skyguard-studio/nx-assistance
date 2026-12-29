import type { Actions, View } from "../actions";
import { button, element } from "../dom";
import es from "../i18n/es.json";
import type { SecurityState } from "../state";

/** Without the field for a code: nothing here invites to try again at once. */
export function securityView(actions: Actions): View<SecurityState> {
  const title = element("h1", "", es.ended.security);
  title.role = "alert";
  const back = button(es.ended.back, "", () => actions.goBack());
  return { root: element("section", "", element("div", "card security", title, back)), update: () => {} };
}
