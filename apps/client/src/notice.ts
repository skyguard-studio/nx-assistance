import { Channel, invoke } from "@tauri-apps/api/core";
import { element, withName } from "./dom";
import es from "./i18n/es.json";

/** The same as `NoticeEvent` in `src-tauri/src/page.rs`. Without a session, `null`. */
type NoticeEvent = {
  technician: string;
  phase: "connecting" | "connected" | "reconnecting" | "finishing";
};

const who = document.getElementById("who")!;
const finish = document.getElementById("finish") as HTMLButtonElement;

document.title = es.title;
finish.textContent = es.active.finish;
finish.addEventListener("click", () => {
  finish.disabled = true;
  void invoke("finish");
});

// It has no focus and does not hear the mouse, which `notice.rs` attends to. If
// it ever had it, what the technician types must not press the button.
addEventListener("keydown", (event) => event.preventDefault(), { capture: true });

const events = new Channel<NoticeEvent | null>();
events.onmessage = (session) => {
  finish.disabled = !session || session.phase === "finishing";
  if (!session) return who.replaceChildren();
  const { phase, technician } = session;
  // What the window says of a cut does not fit here.
  const text = es.active[phase === "reconnecting" ? "reconnectingNotice" : phase];
  const parts = phase === "finishing" ? [text] : withName(text, technician.trim() || null);
  // Only the name is cut if there is no room, so each part goes apart.
  who.replaceChildren(
    ...parts
      .filter((part) => part !== "")
      .map((part) =>
        typeof part === "string"
          ? element("span", part === "…" ? "rest dots" : "rest", part.trim())
          : part,
      ),
  );
};
void invoke("watch_notice", { events });
