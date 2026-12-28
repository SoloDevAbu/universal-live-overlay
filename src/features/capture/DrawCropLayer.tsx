import { type PointerEvent, type RefObject, useEffect, useLayoutEffect, useState } from "react";
import type { Rect } from "@/ipc/bindings/Rect";
import type { Size } from "@/ipc/bindings/Size";
import { cropFromDrag, type Point, pictureArea } from "./drawCrop";

interface DrawCropLayerProps {
  boxRef: RefObject<HTMLElement | null>;
  sourceSize: Size;
  /** The rectangle that is used now, shown until another one is drawn. */
  crop: Rect;
  onDraw: (crop: Rect) => void;
  onCancel: () => void;
}

/**
 * Lies over the preview box and takes the drag that draws the rectangle. The
 * native preview floats above it and is half transparent meanwhile, so the
 * light rectangle on black shows through: what is outside of it looks dimmed.
 *
 * Only for the mouse. The number fields below do the same for the keyboard.
 */
export function DrawCropLayer({ boxRef, sourceSize, crop, onDraw, onCancel }: DrawCropLayerProps) {
  const [drag, setDrag] = useState<{ from: Point; to: Point }>();
  const [boxSize, setBoxSize] = useState<Size>();

  useLayoutEffect(() => {
    const box = boxRef.current;
    if (!box) return;
    const measure = () => {
      const { width, height } = box.getBoundingClientRect();
      setBoxSize({ width, height });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(box);
    return () => observer.disconnect();
  }, [boxRef]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") onCancel();
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onCancel]);

  function drawn(to: Point): Rect | undefined {
    const box = boxRef.current?.getBoundingClientRect();
    if (!drag || !box) return undefined;
    return cropFromDrag(drag.from, to, pictureArea(box, sourceSize, devicePixelRatio), sourceSize);
  }

  const point = (event: PointerEvent): Point => ({ x: event.clientX, y: event.clientY });
  const shown = drag ? drawn(drag.to) : crop;
  const percent = (part: number, whole: number) => `${(part / whole) * 100}%`;

  // The picture's place, in the box's own coordinates.
  const picture = boxSize && pictureArea({ x: 0, y: 0, ...boxSize }, sourceSize, devicePixelRatio);

  return (
    <div
      className="absolute inset-0 cursor-crosshair touch-none overflow-hidden rounded-xl bg-black"
      data-testid="draw-crop"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        // The drag goes on when the pointer leaves the box.
        event.currentTarget.setPointerCapture(event.pointerId);
        setDrag({ from: point(event), to: point(event) });
      }}
      onPointerMove={(event) => {
        if (drag) setDrag({ ...drag, to: point(event) });
      }}
      onPointerUp={(event) => {
        const crop = drawn(point(event));
        setDrag(undefined);
        if (crop) onDraw(crop);
      }}
      onPointerCancel={() => setDrag(undefined)}
    >
      {picture ? (
        <div
          className="absolute"
          style={{
            left: picture.x,
            top: picture.y,
            width: picture.width,
            height: picture.height,
          }}
        >
          {shown ? (
            <div
              className="absolute bg-white outline-3 outline-accent"
              data-testid="drawn-crop"
              style={{
                left: percent(shown.x, sourceSize.width),
                top: percent(shown.y, sourceSize.height),
                width: percent(shown.width, sourceSize.width),
                height: percent(shown.height, sourceSize.height),
              }}
            />
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
