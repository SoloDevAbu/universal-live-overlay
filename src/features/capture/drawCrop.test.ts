import { describe, expect, it } from "vitest";
import { cropFromDrag, pictureArea } from "./drawCrop";

const SOURCE = { width: 1920, height: 1080 };
const AREA = { x: 100, y: 50, width: 480, height: 270 };

describe("cropFromDrag", () => {
  it("turns a drag in any direction into pixels of the source", () => {
    const crop = { x: 400, y: 200, width: 800, height: 400 };
    const corners = [
      { x: 200, y: 100 },
      { x: 400, y: 200 },
    ] as const;
    expect(cropFromDrag(corners[0], corners[1], AREA, SOURCE)).toEqual(crop);
    expect(cropFromDrag(corners[1], corners[0], AREA, SOURCE)).toEqual(crop);
  });

  it("reaches the edges when the drag leaves the picture", () => {
    expect(cropFromDrag({ x: 0, y: 0 }, { x: 9999, y: 9999 }, AREA, SOURCE)).toEqual({
      x: 0,
      y: 0,
      ...SOURCE,
    });
  });

  it("takes neither a click nor a drag beside the picture for a rectangle", () => {
    expect(cropFromDrag({ x: 200, y: 100 }, { x: 203, y: 300 }, AREA, SOURCE)).toBeUndefined();
    expect(cropFromDrag({ x: 10, y: 60 }, { x: 90, y: 160 }, AREA, SOURCE)).toBeUndefined();
  });
});

describe("pictureArea", () => {
  it("fits the picture into the box, whole and centred", () => {
    const box = { x: 10, y: 20, width: 496, height: 416 };
    expect(pictureArea(box, SOURCE)).toEqual({ x: 18, y: 93, width: 480, height: 270 });
  });
});
