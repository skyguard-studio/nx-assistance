import { button, element } from "./dom";
import es from "./i18n/es.json";

/**
 * What `opener` opens: the licences of what others wrote and goes in the program.
 * Gives back what closes it, to call when there is something else to show: what the
 * technician asks for is seen at once.
 */
export function licences(opener: HTMLButtonElement): () => void {
  const text = element("pre", "");
  // So that the keyboard can scroll it.
  text.tabIndex = 0;
  const close = () => dialog.close();
  const title = element("h2", "", es.licences.title);
  title.id = "licences-title";
  const dialog = element(
    "dialog",
    "",
    title,
    text,
    button(es.licences.close, "closeLicences", "", close),
  );
  dialog.setAttribute("aria-labelledby", title.id);
  opener.textContent = es.licences.open;
  opener.addEventListener("click", async () => {
    dialog.showModal();
    // It is long, and almost nobody asks for it.
    text.textContent ||= (await import("../../../THIRD-PARTY-NOTICES.txt?raw")).default;
  });
  document.body.append(dialog);
  return close;
}
