import type { Actions, View } from "../actions";
import { button, element, write } from "../dom";
import es from "../i18n/es.json";
import type { KeyState } from "../state";

export function keyView(actions: Actions): View<KeyState> {
  const problem = element("p", "problem");
  problem.role = "alert";
  const field = element("input", "key");
  field.type = "password";
  field.autocomplete = "off";
  field.id = "key";
  const label = element("label", "", es.key.title);
  label.htmlFor = field.id;
  const cancel = button(es.key.cancel, "quiet", () => actions.keepKey());

  const hint = element("p", "hint", es.key.hint);

  const form = element("form", "card entry", problem, label, hint, field);
  form.append(element("div", "row", element("button", "primary", es.key.save), cancel));
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const key = field.value;
    field.value = "";
    actions.saveKey(key);
  });
  return {
    root: element("section", "", form),
    update: (state) => {
      write(problem, textOf(state.problem));
      cancel.hidden = !state.known;
      if (state.problem) field.focus();
    },
    arrive: () => field.focus(),
  };
}

function textOf(problem: KeyState["problem"]): string {
  if (!problem) return "";
  return problem === "unauthorized" ? es.ended.unauthorized : es.key[problem];
}
