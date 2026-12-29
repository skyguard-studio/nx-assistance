import type { Actions, View } from "../actions";
import { button, element, write } from "../dom";
import es from "../i18n/es.json";
import type { SessionState } from "../state";

/** The image, and under it, never over it, the notices and the bar. */
export function sessionView(actions: Actions, screen: HTMLVideoElement): View<SessionState> {
  screen.ariaLabel = es.session.screen;
  // In the place of the image, while there is none.
  const cut = element("div", "cut", element("span", "spinner"));
  const why = element("p", "");
  cut.append(why);
  cut.role = "status";
  const notices = element("div", "notices");
  notices.role = "status";
  const way = element("span", "");
  const rtt = element("span", "figure");
  const fps = element("span", "figure");
  const viewOnly = element("span", "view-only", es.session.viewOnly);
  const software = element("span", "figure", es.session.software);
  const finish = button(es.session.finish, "stop", () => actions.finish());
  const bar = element("footer", "bar", way, rtt, fps, viewOnly, software);
  bar.append(element("span", "test-build", es.testBuild), finish);

  return {
    root: element("div", "session", element("div", "screen", screen, cut), notices, bar),
    update: (state) => {
      const { figures } = state;
      cut.hidden = !state.reconnecting;
      write(why, state.reconnecting ? es.session.reconnecting : "");
      const rounded = (text: string, n: number) => text.replace("{n}", String(Math.round(n)));
      write(way, figures ? (figures.relayed ? es.session.relayed : es.session.direct) : "");
      write(rtt, figures ? rounded(es.session.rtt, figures.rttMs) : "");
      write(fps, figures ? rounded(es.session.fps, figures.fps) : "");
      viewOnly.hidden = state.control;
      software.hidden = !state.bySoftware;
      finish.disabled = state.finishing;
      const texts = state.notices.map((notice) => es.session.notice[notice]);
      if (texts.join() !== [...notices.children].map((p) => p.textContent).join()) {
        notices.replaceChildren(...texts.map((text) => element("p", "", text)));
      }
    },
  };
}
