import es from "./i18n/es.json";
import { ViewerPeer } from "./viewer/peer";

const element = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

document.title = es.title;
element("test-build").textContent = es.testBuild;
element("state").textContent = es.state.idle;

// Nothing makes the offer yet: that comes with the code entry.
const peer = new ViewerPeer([], element<HTMLVideoElement>("screen"));
peer.onState = (s) => (element("state").textContent = es.state[s]);
addEventListener("pagehide", () => peer.close());
