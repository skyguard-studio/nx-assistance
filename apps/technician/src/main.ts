import type { Actions } from "./actions";
import { element } from "./dom";
import es from "./i18n/es.json";
import { licences } from "./licences";
import { rust } from "./rust";
import { shower } from "./show";
import { type Event, initial, type KeyProblem, reduce } from "./state";
import { Visit } from "./visit";

const byId = (id: string) => document.getElementById(id)!;

document.title = es.title;
byId("brand").append(element("strong", "", es.title), element("span", "", es.brand));
byId("test-build").textContent = es.testBuild;
const closeLicences = licences(byId("licences") as HTMLButtonElement);

let state = initial;
let visit: Visit | undefined;

const hear = (event: Event) => {
  const before = state;
  state = reduce(state, event);
  if (state.view !== before.view) closeLicences();
  document.body.classList.toggle("in-session", state.view === "session");
  if (state !== before || event.type === "opened") show(state);
};

const actions: Actions = {
  connect: (code) => {
    // One at a time. Rust makes sure too.
    if (state.view !== "code") return;
    visit = new Visit(rust, hear);
    void visit.start(code);
  },
  finish: () => void visit?.finish(),
  saveKey: (key) =>
    void rust.setKey(key).then(
      () => hear({ type: "keySaved" }),
      (problem: KeyProblem) => hear({ type: "keyNotSaved", problem }),
    ),
  changeKey: () => hear({ type: "changeKey" }),
  keepKey: () => hear({ type: "keepKey" }),
  goBack: () => hear({ type: "goBack" }),
};
const show = shower(byId("view"), actions, () => visit!.screen);

rust.watch((event) => {
  switch (event.type) {
    case "ended":
      return visit?.end(event.reason);
    case "key":
      return visit?.key(event);
    case "closing":
      return void Promise.resolve(visit?.finish()).then(() => rust.closed());
    default:
      event satisfies never;
  }
});
void rust.hasKey().then((hasKey) => hear({ type: "opened", hasKey }));
