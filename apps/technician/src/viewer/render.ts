/** Shows a live track in a page's `<video>`, muted, as browsers require to
 * start one without a click. `failed` if the browser does not want to. */
export function show(video: HTMLVideoElement, track: MediaStreamTrack, failed: () => void): void {
  video.muted = true;
  video.playsInline = true;
  video.srcObject = new MediaStream([track]);
  video.play().catch((error: unknown) => {
    // The video was taken away before its first image.
    if (!(error instanceof DOMException && error.name === "AbortError")) failed();
  });
}

/** Takes the video away, its last image included. */
export function clear(video: HTMLVideoElement): void {
  video.srcObject = null;
}
