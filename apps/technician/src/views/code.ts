import type { Actions, View } from "../actions";
import { button, element, write } from "../dom";
import es from "../i18n/es.json";
import type { CodeState } from "../state";

export function codeView(actions: Actions): View<CodeState> {
  const problem = element("p", "problem");
  problem.role = "alert";
  const field = element("input", "digits");
  field.type = "text";
  field.inputMode = "numeric";
  field.autocomplete = "off";
  field.spellcheck = false;
  field.placeholder = "0000 0000 0000";
  field.id = "code";
  field.addEventListener("input", () => group(field));
  const label = element("label", "", es.code.title);
  label.htmlFor = field.id;
  const hint = element("p", "hint", es.code.hint);

  const form = element("form", "card entry", problem, label, hint, field);
  const connect = element("button", "primary", es.code.connect);
  const change = button(es.code.changeKey, "quiet", () => actions.changeKey());
  form.append(element("div", "row", connect, change));
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const code = field.value;
    // Whatever comes after, it is not on the screen any more.
    field.value = "";
    actions.connect(code);
  });
  return {
    root: element("section", "", form),
    update: (state) => write(problem, state.problem ? es.ended[state.problem] : ""),
    arrive: () => field.focus(),
  };
}

/** In groups of four, as the client reads it. It never takes a digit away: what
 * is wrong has to be seen. */
function group(field: HTMLInputElement): void {
  const { value } = field;
  if (/[^\d\s-]/.test(value)) return;
  const digits = (text: string) => text.replace(/\D/g, "");
  const grouped = (text: string) => digits(text).replace(/(\d{4})(?=\d)/g, "$1 ");
  const before = value.slice(0, field.selectionStart ?? value.length);
  const next = grouped(value);
  if (next === value) return;
  field.value = next;
  const at = grouped(before).length;
  field.setSelectionRange(at, at);
}
