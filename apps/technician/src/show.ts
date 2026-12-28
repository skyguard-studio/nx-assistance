import type { Actions, View } from "./actions";
import type { State } from "./state";
import { codeView } from "./views/code";
import { keyView } from "./views/key";
import { securityView } from "./views/security";
import { sessionView } from "./views/session";
import { waitingView } from "./views/waiting";

/** Shows each state in `place`. `screen` gives the image of the visit. */
export function shower(
  place: HTMLElement,
  actions: Actions,
  screen: () => HTMLVideoElement,
): (state: State) => void {
  const make: { [V in State["view"]]: () => View<Extract<State, { view: V }>> } = {
    key: () => keyView(actions),
    code: () => codeView(actions),
    waiting: () => waitingView(actions),
    session: () => sessionView(actions, screen()),
    security: () => securityView(actions),
  };
  let current: { name: State["view"]; view: View<State> } | undefined;
  return (state) => {
    const isNew = current?.name !== state.view;
    if (!current || isNew) {
      current = { name: state.view, view: make[state.view]() as View<State> };
    }
    current.view.update(state);
    if (!isNew) return;
    place.replaceChildren(current.view.root);
    current.view.arrive?.();
  };
}
