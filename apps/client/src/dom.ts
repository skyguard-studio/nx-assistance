import es from "./i18n/es.json";

type Child = Node | string;

export function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const made = document.createElement(tag);
  if (className) made.className = className;
  made.append(...children);
  return made;
}

/** `action` also finds the button again when its view is drawn anew. */
export function button(
  text: string,
  action: string,
  className: string,
  onClick: () => void,
): HTMLButtonElement {
  const made = element("button", className, text);
  made.type = "button";
  made.dataset.action = action;
  made.addEventListener("click", onClick);
  return made;
}

/**
 * A text with the technician's name, which nobody has verified: always as text,
 * and set apart so that its characters cannot turn the rest around.
 */
export function withName(text: string, technician: string | null): Child[] {
  const [before = "", after = ""] = text.split("{nombre}");
  const someone = before ? es.someone.charAt(0).toLowerCase() + es.someone.slice(1) : es.someone;
  return [before, element("bdi", "name", technician ?? someone), after];
}
