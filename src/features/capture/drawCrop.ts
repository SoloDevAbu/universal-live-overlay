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

type Area = Point & Size;

/**
 * Where a picture lies in the preview box, whole and centred, in CSS pixels.
 * The preview of a long thin window can be a little larger than its picture
 * (see `previewFrame`); the engine then leaves the rest around it empty.
 */
export function pictureArea(box: Area, picture: Size): Area {
  const fit = Math.min(
    (box.width - 2 * PREVIEW_PADDING) / picture.width,
    (box.height - 2 * PREVIEW_PADDING) / picture.height,
  );
  const width = picture.width * fit;
  const height = picture.height * fit;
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
