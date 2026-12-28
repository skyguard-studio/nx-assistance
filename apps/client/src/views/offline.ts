import type { View } from "../actions";
import { element } from "../dom";
import es from "../i18n/es.json";
import type { OfflineState } from "../state";

export const offlineView: View<OfflineState> = () =>
  element("section", "offline", element("h1", "", es.offline.title));
