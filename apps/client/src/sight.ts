/**
 * Says `true` once the page has been in sight for `ms` without a break, and
 * `false` when it stops being so. The page of a minimised window is not.
 */
export function whileInSight(ms: number, gone: AbortSignal, say: (so: boolean) => void): void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const look = () => {
    clearTimeout(timer);
    say(false);
    if (document.visibilityState === "visible") timer = setTimeout(() => say(true), ms);
  };
  look();
  document.addEventListener("visibilitychange", look, { signal: gone });
  gone.addEventListener("abort", () => clearTimeout(timer));
}
