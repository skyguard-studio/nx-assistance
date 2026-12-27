/** A place on the image: 0 is its first pixel and 65535 its last one. */
export type Position = { x: number; y: number };
export type Point = { clientX: number; clientY: number };
type Area = { left: number; top: number; width: number; height: number };

/**
 * Where a point of the page is on the image. `null` outside of it, except while a
 * button is held: then it is the nearest point of its edge.
 */
export function positionAt(e: Point, video: HTMLVideoElement, held: boolean): Position | null {
  // The image may begin or end in the middle of a pixel.
  return place(e, reachable(video), held ? Infinity : 1 / devicePixelRatio);
}

/** The point of the page where that place of the image is: what `positionAt`
 * undoes. `null` without an image. */
export function pointAt({ x, y }: Position, video: HTMLVideoElement): Point | null {
  const { left, top, width, height } = reachable(video);
  if (!(width > 0 && height > 0)) return null;
  return { clientX: left + (x / 65535) * width, clientY: top + (y / 65535) * height };
}

/** What the image takes across the page. Not a number without an image. */
export function widthOf(video: HTMLVideoElement): number {
  const { videoWidth, videoHeight } = video;
  return imageArea(video.getBoundingClientRect(), videoWidth, videoHeight).width;
}

/** From the first pixel to the last one: the edges of the other screen can be
 * reached, whatever the size of the image here. */
function reachable(video: HTMLVideoElement): Area {
  const { videoWidth, videoHeight } = video;
  const area = imageArea(video.getBoundingClientRect(), videoWidth, videoHeight);
  const pixel = 1 / devicePixelRatio;
  area.width -= pixel;
  area.height -= pixel;
  return area;
}

/** Where an image of `w` x `h` is if it fills the video keeping its proportions. */
export function imageArea(video: Area, w: number, h: number): Area {
  const isWider = video.width * h > video.height * w;
  const width = isWider ? (video.height * w) / h : video.width;
  const height = isWider ? video.height : (video.width * h) / w;
  return {
    left: video.left + (video.width - width) / 2,
    top: video.top + (video.height - height) / 2,
    width,
    height,
  };
}

/** Up to `margin` outside of the area it is its nearest point. */
export function place(e: Point, area: Area, margin: number): Position | null {
  const x = along(e.clientX - area.left, area.width, margin);
  const y = along(e.clientY - area.top, area.height, margin);
  return x === null || y === null ? null : { x, y };
}

function along(at: number, length: number, margin: number): number | null {
  // Also if there is no image yet, whose size is not a number.
  if (!(length > 0) || at < -margin || at > length + margin) return null;
  return Math.round((Math.min(Math.max(at, 0), length) / length) * 65535);
}
