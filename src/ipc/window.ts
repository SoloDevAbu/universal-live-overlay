/**
 * Where the main window is on the desktop. Only the capture preview needs
 * this: it is a native overlay placed exactly over a part of this window.
 */
import { getCurrentWindow } from "@tauri-apps/api/window";

export interface WindowGeometry {
  /** Top-left corner of the window's content area, in desktop pixels. */
  x: number;
  y: number;
  /** Desktop pixels per CSS pixel. */
  scale: number;
}

/** The window this code runs in, or `undefined` outside the desktop app (a browser, most tests). */
function currentWindow() {
  try {
    return getCurrentWindow();
  } catch {
    return undefined;
  }
}

/** Rejects outside the desktop app. */
export async function getWindowGeometry(): Promise<WindowGeometry> {
  const current = currentWindow();
  if (!current) throw new Error("no native window");
  const [position, scale] = await Promise.all([current.innerPosition(), current.scaleFactor()]);
  return { x: position.x, y: position.y, scale };
}

export async function isWindowFocused(): Promise<boolean> {
  return (await currentWindow()?.isFocused()) ?? true;
}

/**
 * Calls `onGeometry` after the window moved, changed size or changed display
 * scale, and `onFocus` when it gains or loses focus. Returns a function that
 * stops listening; it is safe to call before the subscriptions are ready.
 */
export function watchWindow(handlers: {
  onGeometry: () => void;
  onFocus: (focused: boolean) => void;
}): () => void {
  const current = currentWindow();
  if (!current) return () => {};
  let stopped = false;
  const stops: Array<() => void> = [];
  // Ending a subscription is itself a call to the native side and can fail
  // when the window is going away; there is nothing to do about it then.
  const end = (stop: () => unknown) => {
    Promise.resolve()
      .then(stop)
      .catch(() => {});
  };
  const keep = (subscription: Promise<() => void>) => {
    subscription
      .then((stop) => {
        if (stopped) end(stop);
        else stops.push(stop);
      })
      .catch(() => {
        // Without the subscription the preview only follows page layout changes.
      });
  };
  keep(current.onMoved(handlers.onGeometry));
  keep(current.onResized(handlers.onGeometry));
  keep(current.onScaleChanged(handlers.onGeometry));
  keep(current.onFocusChanged(({ payload }) => handlers.onFocus(payload)));
  return () => {
    stopped = true;
    for (const stop of stops) end(stop);
  };
}
