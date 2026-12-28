import type { Actions, View } from "./actions";
import type { ClientState } from "./state";
import { activeView } from "./views/active";
import { codeView } from "./views/code";
import { consentView } from "./views/consent";
import { endedView } from "./views/ended";
import { offlineView } from "./views/offline";

const views: { [V in ClientState["view"]]: View<Extract<ClientState, { view: V }>> } = {
  code: codeView,
  consent: consentView,
  active: activeView,
  ended: endedView,
  offline: offlineView,
};

/** Draws each state in `place`, instead of the one before. */
export function shower(place: HTMLElement, actions: Actions): (state: ClientState) => void {
  let before: { view: ClientState["view"]; gone: AbortController } | undefined;
  return (state) => {
    before?.gone.abort();
    const focused = before?.view === state.view ? focusedAction(place) : undefined;
    const gone = new AbortController();
    before = { view: state.view, gone };
    const view = views[state.view] as View<ClientState>;
    place.replaceChildren(view(state, actions, gone.signal));
    // Whoever uses the keyboard stays where they were, but only within a view,
    // and never on what answers a request.
    if (focused && state.view !== "consent") {
      place.querySelector<HTMLElement>(`[data-action="${focused}"]`)?.focus();
    }
  };
}

function focusedAction(place: HTMLElement): string | undefined {
  const focused = document.activeElement;
  return focused instanceof HTMLElement && place.contains(focused)
    ? focused.dataset.action
    : undefined;
}
