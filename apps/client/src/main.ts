import { Channel, invoke } from "@tauri-apps/api/core";
import type { Actions } from "./actions";
import { element } from "./dom";
import es from "./i18n/es.json";
import { licences } from "./licences";
import { shower } from "./show";
import { type AgentEvent, initial, reduce } from "./state";

const byId = (id: string) => document.getElementById(id)!;

document.title = es.title;
byId("brand").append(element("strong", "", es.title), element("span", "", es.brand));
byId("test-build").textContent = es.testBuild;
const closeLicences = licences(byId("licences") as HTMLButtonElement);

const actions: Actions = {
  newCode: () => void invoke("new_code"),
  goBack: () => void invoke("go_back"),
  accept: (request, control) => void invoke("accept", { request, control }),
  reject: (request) => void invoke("reject", { request }),
  finish: () => void invoke("finish"),
  expired: () => hear({ type: "codeExpired" }),
};

let state = initial;
const show = shower(byId("view"), actions);
const hear = (event: AgentEvent) => {
  const before = state;
  state = reduce(state, event, performance.now());
  if (state.view !== before.view) closeLicences();
  show(state);
};
show(state);

// The first event says what to show now, whatever this page has missed.
const events = new Channel<AgentEvent>();
events.onmessage = hear;
void invoke("watch", { events });
