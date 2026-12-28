import type { Actions, View } from "../actions";
import { button, element, write } from "../dom";
import es from "../i18n/es.json";
import type { SessionState } from "../state";

/** The image, and under it, never over it, the notices and the bar. */
export function sessionView(actions: Actions, screen: HTMLVideoElement): View<SessionState> {
  screen.ariaLabel = es.session.screen;
  const notices = element("div", "notices");
  notices.role = "status";
  const way = element("span", "");
  const rtt = element("span", "figure");
  const fps = element("span", "figure");
  const viewOnly = element("span", "view-only", es.session.viewOnly);
  const finish = button(es.session.finish, "stop", () => actions.finish());
  const bar = element("footer", "bar", way, rtt, fps, viewOnly);
  bar.append(element("span", "test-build", es.testBuild), finish);

  return {
    root: element("div", "session", element("div", "screen", screen), notices, bar),
    update: (state) => {
      const { figures } = state;
      if (figures) {
        write(way, figures.relayed ? es.session.relayed : es.session.direct);
        write(rtt, es.session.rtt.replace("{n}", String(Math.round(figures.rttMs))));
        write(fps, es.session.fps.replace("{n}", String(Math.round(figures.fps))));
      }
      viewOnly.hidden = state.control;
      finish.disabled = state.finishing;
      const texts = state.notices.map((notice) => es.session.notice[notice]);
      if (texts.join() !== [...notices.children].map((p) => p.textContent).join()) {
        notices.replaceChildren(...texts.map((text) => element("p", "", text)));
      }
    },
  };
}
