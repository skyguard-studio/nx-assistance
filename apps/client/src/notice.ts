import { Channel, invoke } from "@tauri-apps/api/core";
import { element, withName } from "./dom";
import es from "./i18n/es.json";

/** The same as `NoticeEvent` in `src-tauri/src/page.rs`. Without a session, `null`. */
type NoticeEvent = { technician: string; connected: boolean; finishing: boolean };

const who = document.getElementById("who")!;
const finish = document.getElementById("finish") as HTMLButtonElement;

document.title = es.title;
finish.textContent = es.active.finish;
finish.addEventListener("click", () => {
  finish.disabled = true;
  void invoke("finish");
});

// What the technician types must never press the button, so nothing here
// listens to the keyboard. With it, the person finishes from the main window.
addEventListener("keydown", (event) => event.preventDefault(), { capture: true });
addEventListener("mousedown", (event) => event.preventDefault());

// The Rust side moves it, always within the screen.
who.addEventListener("pointerdown", (event) => {
  if (event.button !== 0) return;
  who.setPointerCapture(event.pointerId);
  void invoke("grab_notice");
});
who.addEventListener("pointermove", (event) => {
  if (who.hasPointerCapture(event.pointerId)) void invoke("drag_notice");
});

const events = new Channel<NoticeEvent | null>();
events.onmessage = (session) => {
  finish.disabled = !session || session.finishing;
  if (!session) return who.replaceChildren();
  const text = session.connected ? es.active.connected : es.active.connecting;
  // Only the name is cut if there is no room.
  const parts = session.finishing
    ? [es.active.finishing]
    : withName(text, session.technician.trim() || null);
  who.replaceChildren(
    ...parts.map((part) => (typeof part === "string" ? element("span", "rest", part) : part)),
  );
};
void invoke("watch_notice", { events });
