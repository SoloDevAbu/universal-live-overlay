/**
 * Drawing the captured rectangle with the mouse. The preview shows the whole
 * source meanwhile; it lets the pointer through, so the page under it sees
 * the drag.
 */
import type { Rect } from "@/ipc/bindings/Rect";
import type { Size } from "@/ipc/bindings/Size";

export interface Point {
  x: number;
  y: number;
}

/** Shortest drag in CSS pixels that counts as drawing and not as a click. */
const SHORTEST_DRAG = 5;

/** Space kept free inside the preview box, in CSS pixels. */
export const PREVIEW_PADDING = 8;

/** The engine's smallest overlay side, in desktop pixels. */
export const MIN_SIDE = 32;

type Area = Point & Size;

/**
 * Where the preview of a picture lies in its box, whole and centred, in CSS
 * pixels. A long thin picture (a status bar, a ticker) would be thinner than
 * the engine's smallest overlay: its short side is stretched to that.
 * `scale` is how many desktop pixels a CSS pixel has.
 */
export function pictureArea(box: Area, picture: Size, scale: number): Area {
  const fit = Math.min(
    (box.width - 2 * PREVIEW_PADDING) / picture.width,
    (box.height - 2 * PREVIEW_PADDING) / picture.height,
  );
  const width = Math.max(picture.width * fit, MIN_SIDE / scale);
  const height = Math.max(picture.height * fit, MIN_SIDE / scale);
  return {
    x: box.x + (box.width - width) / 2,
    y: box.y + (box.height - height) / 2,
    width,
    height,
  };
}

/**
 * The part of the source between two corners of a drag, in source pixels.
 * What lies beside the picture counts as its edge, so a drag that begins or
 * ends outside reaches the last pixel. `undefined` for a mere click.
 */
export function cropFromDrag(from: Point, to: Point, area: Area, source: Size): Rect | undefined {
  if (!(area.width > 0 && area.height > 0)) return undefined;
  const column = (x: number) =>
    Math.round(Math.min(Math.max((x - area.x) / area.width, 0), 1) * source.width);
  const row = (y: number) =>
    Math.round(Math.min(Math.max((y - area.y) / area.height, 0), 1) * source.height);
  if (Math.abs(from.x - to.x) < SHORTEST_DRAG || Math.abs(from.y - to.y) < SHORTEST_DRAG) {
    return undefined;
  }
  const [left, right] = [column(from.x), column(to.x)].sort((a, b) => a - b) as [number, number];
  const [top, bottom] = [row(from.y), row(to.y)].sort((a, b) => a - b) as [number, number];
  if (right === left || bottom === top) return undefined;
  return { x: left, y: top, width: right - left, height: bottom - top };
}
