import { type RefObject, useEffect, useRef, useState } from "react";
import type { CaptureTarget } from "@/ipc/bindings/CaptureTarget";
import type { Rect } from "@/ipc/bindings/Rect";
import type { Size } from "@/ipc/bindings/Size";
import { closeOverlay, type OverlayInfo } from "@/ipc/commands";
import { getWindowGeometry, isWindowFocused, watchWindow } from "@/ipc/window";
import { describeError } from "@/lib/errors";
import { useOverlaysStore } from "@/stores/overlays";
import { PreviewController, type PreviewSpec } from "./previewController";

/** The engine's smallest overlay side, in desktop pixels. */
const MIN_SIDE = 32;
/** Space kept free inside the preview box, in CSS pixels. */
const PADDING = 8;

/**
 * A reload of the webview does not run cleanup, which would leave the preview
 * floating with nothing that knows its id. The id is kept here for that case.
 */
const LEFTOVER_KEY = "ulo.previewOverlay";

/** Closes a preview left behind by an earlier load of the window. */
export function closeLeftoverPreview(): void {
  try {
    const id = Number(sessionStorage.getItem(LEFTOVER_KEY));
    sessionStorage.removeItem(LEFTOVER_KEY);
    if (Number.isInteger(id) && id > 0) closeOverlay(id).catch(() => {});
  } catch {
    // No session storage: nothing was remembered either.
  }
}

function remember(id: number | undefined): void {
  try {
    if (id === undefined) sessionStorage.removeItem(LEFTOVER_KEY);
    else sessionStorage.setItem(LEFTOVER_KEY, String(id));
  } catch {
    // See closeLeftoverPreview.
  }
}

/**
 * The largest rectangle with the picture's proportions that fits into the
 * box, centred, in desktop pixels. `undefined` when the box cannot hold a
 * preview: not laid out, too small, or scrolled partly out of view.
 */
export function previewFrame(
  box: DOMRect,
  viewport: { width: number; height: number },
  picture: Size,
  window: { x: number; y: number; scale: number },
): Rect | undefined {
  if (picture.width <= 0 || picture.height <= 0) return undefined;
  if (box.top < 0 || box.left < 0 || box.bottom > viewport.height || box.right > viewport.width) {
    return undefined;
  }
  const room = { width: box.width - 2 * PADDING, height: box.height - 2 * PADDING };
  const fit = Math.min(room.width / picture.width, room.height / picture.height);
  const width = Math.round(picture.width * fit * window.scale);
  const height = Math.round(picture.height * fit * window.scale);
  if (!(width >= MIN_SIDE && height >= MIN_SIDE)) return undefined;
  const centreX = box.left + box.width / 2;
  const centreY = box.top + box.height / 2;
  return {
    x: Math.round(window.x + centreX * window.scale - width / 2),
    y: Math.round(window.y + centreY * window.scale - height / 2),
    width,
    height,
  };
}

export interface NativePreviewRequest {
  target: CaptureTarget;
  crop: Rect | null;
  /** Size of the whole source, as far as it is known. */
  sourceSize: Size;
}

export type NativePreviewState =
  | { status: "off" }
  | { status: "starting" }
  | { status: "live"; overlay: OverlayInfo }
  | { status: "error"; message: string };

/**
 * Shows `request` as a live native overlay over the element in `boxRef`, and
 * keeps it there while the window moves, the page scrolls or the box changes
 * size. The preview is hidden while the window is in the background, because
 * it floats above other applications, and closed when the screen is left.
 */
export function useNativePreview(
  boxRef: RefObject<HTMLElement | null>,
  request: NativePreviewRequest | undefined,
): NativePreviewState {
  const [state, setState] = useState<NativePreviewState>({ status: "off" });
  const requestRef = useRef(request);
  const actionsRef = useRef({ place: () => {}, forgetFailure: () => {} });
  requestRef.current = request;

  useEffect(() => {
    let active = true;
    let focused = true;
    let scheduled = false;
    let reported = false;
    const setPreviewId = useOverlaysStore.getState().setPreviewId;

    const controller = new PreviewController({
      onOverlay: (overlay) => {
        remember(overlay?.id);
        setPreviewId(overlay?.id);
        if (!active) return;
        setState(overlay ? { status: "live", overlay } : { status: "off" });
      },
      onError: (error) => {
        if (!active) return;
        reported = true;
        setState({
          status: "error",
          message: describeError(error, "The preview could not be shown."),
        });
      },
    });

    async function place() {
      scheduled = false;
      const wanted = requestRef.current;
      const box = boxRef.current;
      if (!active) return;
      if (!wanted || !box) {
        controller.set(null);
        return;
      }
      let geometry: Awaited<ReturnType<typeof getWindowGeometry>>;
      try {
        geometry = await getWindowGeometry();
      } catch {
        return;
      }
      // The wish can have changed while the window was asked where it is.
      if (!active || requestRef.current !== wanted) return;
      const picture = wanted.crop ?? wanted.sourceSize;
      const frame = previewFrame(
        box.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
        picture,
        geometry,
      );
      if (!frame) {
        controller.set(null);
        return;
      }
      const spec: PreviewSpec = {
        target: wanted.target,
        crop: wanted.crop,
        frame,
        visible: focused && document.visibilityState === "visible",
      };
      controller.set(spec);
    }

    function schedule() {
      // After a failure nothing is tried again until the choice changes.
      if (scheduled || !active || reported) return;
      scheduled = true;
      requestAnimationFrame(() => void place());
    }
    actionsRef.current = {
      place: schedule,
      forgetFailure: () => {
        reported = false;
      },
    };

    isWindowFocused().then(
      (value) => {
        focused = value;
        schedule();
      },
      () => {},
    );
    const stopWatching = watchWindow({
      onGeometry: schedule,
      onFocus: (value) => {
        focused = value;
        schedule();
      },
    });
    const observer = new ResizeObserver(schedule);
    if (boxRef.current) observer.observe(boxRef.current);
    window.addEventListener("resize", schedule);
    // Capturing, because the scrolling element is the shell's content area.
    window.addEventListener("scroll", schedule, true);
    document.addEventListener("visibilitychange", schedule);

    return () => {
      active = false;
      stopWatching();
      observer.disconnect();
      window.removeEventListener("resize", schedule);
      window.removeEventListener("scroll", schedule, true);
      document.removeEventListener("visibilitychange", schedule);
      controller.set(null);
    };
  }, [boxRef]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: the fields of the request are what matters, not its identity
  useEffect(() => {
    actionsRef.current.forgetFailure();
    if (request) {
      setState((current) => (current.status === "live" ? current : { status: "starting" }));
    } else {
      setState({ status: "off" });
    }
    actionsRef.current.place();
  }, [
    request?.target.kind,
    request?.target.id,
    request?.crop?.x,
    request?.crop?.y,
    request?.crop?.width,
    request?.crop?.height,
    request?.sourceSize.width,
    request?.sourceSize.height,
  ]);

  return state;
}
