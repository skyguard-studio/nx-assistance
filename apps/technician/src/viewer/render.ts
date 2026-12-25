/** Shows a live track in a page's `<video>`, muted, as browsers require to
 * start one without a click. */
export function show(video: HTMLVideoElement, track: MediaStreamTrack): void {
  video.muted = true;
  video.playsInline = true;
  video.srcObject = new MediaStream([track]);
  // It is rejected if the video is taken away before the first image.
  video.play().catch(() => {});
}

/** Takes the video away, its last image included. */
export function clear(video: HTMLVideoElement): void {
  video.srcObject = null;
}
