import { type RefObject, useEffect, useRef, useState } from "react";
import type { CaptureTarget } from "@/ipc/bindings/CaptureTarget";
import type { Rect } from "@/ipc/bindings/Rect";
import type { Size } from "@/ipc/bindings/Size";
import { closeOverlay, type OverlayInfo } from "@/ipc/commands";
import { getWindowGeometry, isWindowFocused, watchWindow } from "@/ipc/window";
import { describeError } from "@/lib/errors";
import { useAgentsStore } from "@/stores/agents";
import { useOverlaysStore } from "@/stores/overlays";
import { PREVIEW_PADDING, pictureArea } from "./drawCrop";
import { PreviewController, type PreviewSpec } from "./previewController";

/** The engine's smallest overlay side, in desktop pixels. */
const MIN_SIDE = 32;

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
 * preview: not laid out, too small, or scrolled partly out of view. Never smaller than the
 * engine's smallest overlay.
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
  const room = {
    width: box.width - 2 * PREVIEW_PADDING,
    height: box.height - 2 * PREVIEW_PADDING,
  };
  if (!(room.width * window.scale >= MIN_SIDE && room.height * window.scale >= MIN_SIDE)) {
    return undefined;
  }
  // A long thin picture (a status bar, a ticker) would be thinner than the
  // engine's smallest overlay: its short side is kept at that minimum.
  const area = pictureArea(box, picture);
  const width = Math.max(Math.round(area.width * window.scale), MIN_SIDE);
  const height = Math.max(Math.round(area.height * window.scale), MIN_SIDE);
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
  /** The page under the preview shows through it, for drawing on it. */
  seeThrough?: boolean;
}

/** While drawing: the picture can still be read, and so can the page under it. */
const SEE_THROUGH_PERCENT = 55;

export type NativePreviewState =
  | { status: "off" }
  | { status: "starting" }
  /** The preview box is out of view or too small to hold a preview. */
  | { status: "noRoom" }
  | { status: "live"; overlay: OverlayInfo }
  /** Something else closed the preview: emergency recovery. It must not come back by itself. */
  | { status: "closed" }
  | { status: "error"; message: string };

/**
 * Shows `request` as a live native overlay over the element in `boxRef`, and
 * keeps it there while the window moves, the page scrolls or the box changes
 * size. The preview is hidden while the window is in the background, because
 * it floats above other applications, and while an agent waits for an answer, and closed when the screen is left.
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
        setState((current) =>
          overlay
            ? { status: "live", overlay }
            : current.status === "live"
              ? { status: "off" }
              : current,
        );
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

    // The engine lists the preview like any overlay, so one that leaves the
    // list without being closed from here was closed by somebody else.
    let listed: number | undefined;
    const stopFollowing = useOverlaysStore.subscribe(({ overlays }) => {
      const preview = overlays.find((overlay) => overlay.preview);
      if (preview) {
        listed = preview.id;
      } else if (listed !== undefined) {
        const closed = controller.shows(listed);
        listed = undefined;
        if (!closed || !active) return;
        reported = true;
        controller.set(null);
        setState({ status: "closed" });
      }
    });

    async function place() {
      let geometry: Awaited<ReturnType<typeof getWindowGeometry>>;
      try {
        geometry = await getWindowGeometry();
      } catch {
        return;
      }
      // Read only now: the wish can have changed while the window was asked where it is.
      const wanted = requestRef.current;
      const box = boxRef.current;
      if (!active || reported) return;
      if (!wanted || !box) {
        controller.set(null);
        return;
      }
      const frame = previewFrame(
        box.getBoundingClientRect(),
        { width: window.innerWidth, height: window.innerHeight },
        wanted.crop ?? wanted.sourceSize,
        geometry,
      );
      if (!frame) {
        controller.set(null);
        setState((current) => (current.status === "noRoom" ? current : { status: "noRoom" }));
        return;
      }
      setState((current) => (current.status === "noRoom" ? { status: "starting" } : current));
      const spec: PreviewSpec = {
        target: wanted.target,
        crop: wanted.crop,
        frame,
        // A question about an agent opens over the page, and the preview would cover it.
        visible:
          focused &&
          document.visibilityState === "visible" &&
          !useAgentsStore.getState().status?.question,
        opacityPercent: wanted.seeThrough ? SEE_THROUGH_PERCENT : 100,
      };
      controller.set(spec);
    }

    let frameRequest = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    function run() {
      cancelAnimationFrame(frameRequest);
      clearTimeout(timer);
      scheduled = false;
      void place();
    }
    function schedule() {
      // After a failure nothing is tried again until the choice changes.
      if (scheduled || !active || reported) return;
      scheduled = true;
      // Once per painted frame while the window is dragged. A hidden or
      // minimized window paints no frames, and that is exactly when the
      // preview has to be hidden, so a timer stands behind it.
      frameRequest = requestAnimationFrame(run);
      timer = setTimeout(run, 100);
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
    const stopFollowingQuestions = useAgentsStore.subscribe(schedule);
    const observer = new ResizeObserver(schedule);
    if (boxRef.current) observer.observe(boxRef.current);
    window.addEventListener("resize", schedule);
    // Capturing, because the scrolling element is the shell's content area.
    window.addEventListener("scroll", schedule, true);
    document.addEventListener("visibilitychange", schedule);

    return () => {
      active = false;
      stopFollowing();
      stopWatching();
      stopFollowingQuestions();
      observer.disconnect();
      window.removeEventListener("resize", schedule);
      window.removeEventListener("scroll", schedule, true);
      document.removeEventListener("visibilitychange", schedule);
      cancelAnimationFrame(frameRequest);
      clearTimeout(timer);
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

  // Whatever the screen shows above the box can appear or go and move it,
  // which nothing else reports. Placing it where it already is does nothing.
  useEffect(() => {
    actionsRef.current.place();
  });

  return state;
}
