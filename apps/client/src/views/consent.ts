import type { View } from "../actions";
import { button, element, withName } from "../dom";
import es from "../i18n/es.json";
import { whileInSight } from "../sight";
import type { ConsentState } from "../state";

/** Time to see what is asked before it can be accepted. */
const LOOK_MS = 1000;

export const consentView: View<ConsentState> = ({ request, technician }, actions, gone) => {
  const view = allowance(es.consent.view);
  // Without it there is nothing to accept. It is not disabled, so that the
  // keyboard and a screen reader get to it.
  view.box.ariaDisabled = "true";
  view.box.addEventListener("click", (event) => event.preventDefault());
  const control = allowance(es.consent.control);

  const accept = button(es.consent.accept, "accept", "primary", () =>
    actions.accept(request, control.box.checked),
  );
  whileInSight(LOOK_MS, gone, (seen) => (accept.disabled = !seen));

  // No button has the focus: a space on its way must not press any.
  return element(
    "section",
    "consent",
    element("h1", "", ...withName(es.consent.title, technician)),
    element("p", "unverified", es.consent.unverified),
    element(
      "fieldset",
      "",
      element("legend", "", es.consent.allows),
      view.label,
      control.label,
    ),
    element(
      "div",
      "choices",
      accept,
      button(es.consent.reject, "reject", "", () => actions.reject(request)),
    ),
  );
};

function allowance(text: string) {
  const box = element("input", "");
  box.type = "checkbox";
  box.checked = true;
  return { box, label: element("label", "", box, element("span", "", text)) };
}
