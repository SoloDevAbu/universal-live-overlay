/**
 * Typed subscriptions to events the native side emits.
 *
 * Pattern: Rust owns the state and emits a small event when it changes. A
 * store subscribes here once and replaces its copy with the payload.
 * Components read the store and never listen to events themselves.
 *
 * Events carry state summaries only. Live video frames never pass through
 * here: they stay in the native capture and rendering pipeline.
 */
import { listen } from "@tauri-apps/api/event";
import type { AgentsStatus } from "./bindings/AgentsStatus";
import type { LayoutInfo } from "./bindings/LayoutInfo";
import type { OverlayInfo } from "./bindings/OverlayInfo";
import type { ShortcutInfo } from "./bindings/ShortcutInfo";
import type { UpdateStatus } from "./bindings/UpdateStatus";

/** Every event the frontend may receive, with its payload type. */
export interface IpcEventMap {
  /** The full list of overlays, sent after any overlay is created, changed or closed. */
  "overlays:changed": OverlayInfo[];
  /** Every shortcut, sent after any of them was changed, reset or dropped with its overlay. */
  "shortcuts:changed": ShortcutInfo[];
  /** Every saved layout in order, sent after any of them was saved, changed, used or deleted. */
  "layouts:changed": LayoutInfo[];
  /** The agents, what they did and the open question, sent after any of it changed. */
  "agents:changed": AgentsStatus;
  /** How far an update is, sent after every change of it. */
  "updates:changed": UpdateStatus;
  /**
   * A combination the app has registered, pressed while the shortcut editor
   * records (see `setShortcutRecording`), in its canonical spelling.
   */
  "shortcuts:recorded": string;
  /** The path of a screen to open, such as "/capture". Sent by the tray menu and shortcuts. */
  "app:navigate": string;
}

export type IpcEventName = keyof IpcEventMap;

/** False in a plain browser (frontend development) and in tests without a mocked IPC. */
function hasNativeSide(): boolean {
  return "__TAURI_INTERNALS__" in window;
}

/**
 * Calls `handler` with the payload of every `name` event. Returns a function
 * that stops listening; it is safe to call before the subscription is ready.
 */
export function onIpcEvent<K extends IpcEventName>(
  name: K,
  handler: (payload: IpcEventMap[K]) => void,
): () => void {
  if (!hasNativeSide()) return () => {};

  let stopped = false;
  let unlisten: (() => void) | undefined;
  listen<IpcEventMap[K]>(name, (event) => {
    if (!stopped) handler(event.payload);
  })
    .then((fn) => {
      if (stopped) fn();
      else unlisten = fn;
    })
    .catch(() => {
      // Without a subscription the store keeps its last state, which is the
      // safe outcome. Nothing useful can be shown to the user here.
    });

  return () => {
    stopped = true;
    unlisten?.();
  };
}
