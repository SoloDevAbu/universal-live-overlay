/**
 * The overlays that currently exist.
 *
 * The native engine owns this list. It sends all of it with the
 * "overlays:changed" event after every change (see ipc/events.ts), and
 * `replaceAll` is what that subscription calls. The actions here only ask the
 * engine; what the screens show always comes back through the event.
 */
import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import {
  type CaptureTarget,
  type CreateOverlay,
  closeOverlay,
  createOverlay,
  type OverlayId,
  type OverlayInfo,
  type OverlayPatch,
  reconnectOverlay,
  updateOverlay,
} from "@/ipc/commands";
import { describeError, errorCode } from "@/lib/errors";
import { showToast } from "./toasts";

/** The engine's own limit for an overlay name. */
export const OVERLAY_NAME_MAX_LENGTH = 80;

/** How far a duplicate is moved from its original, in desktop pixels. */
const DUPLICATE_OFFSET = 32;

interface OverlaysStore {
  /** Every overlay the engine has, the capture screen's preview included. */
  overlays: OverlayInfo[];
  /**
   * The overlay the capture screen uses as its live preview. It is a real
   * overlay to the engine and is left out wherever the user's overlays are listed.
   */
  previewId: OverlayId | undefined;
  replaceAll: (overlays: OverlayInfo[]) => void;
  setPreviewId: (id: OverlayId | undefined) => void;
  /** Resolves with the new overlay, or rejects with the command's error. */
  create: (request: CreateOverlay) => Promise<OverlayInfo>;
  /** Changes an overlay. Tells the user when it fails and resolves with whether it worked. */
  update: (id: OverlayId, patch: OverlayPatch) => Promise<boolean>;
  /** Resolves with the copy's id, or `undefined` after telling the user why not. */
  duplicate: (id: OverlayId) => Promise<OverlayId | undefined>;
  /**
   * Gives a lost overlay its own source back, or the one in `target`.
   * Rejects with the command's error.
   */
  reconnect: (id: OverlayId, target?: CaptureTarget) => Promise<void>;
  /** Resolves with whether the overlay is gone now. */
  remove: (id: OverlayId) => Promise<boolean>;
}

/**
 * A name cut to what the engine accepts. It counts characters, not UTF-16
 * units, and half an emoji at the cut would not even reach it as text.
 */
export function fitOverlayName(name: string, room = OVERLAY_NAME_MAX_LENGTH): string {
  return Array.from(name.trim()).slice(0, room).join("").trim();
}

function copyName(name: string): string {
  const suffix = " copy";
  return `${fitOverlayName(name, OVERLAY_NAME_MAX_LENGTH - suffix.length)}${suffix}`;
}

export const useOverlaysStore = create<OverlaysStore>()((set, get) => {
  /** An answer can be older than an event that has already been shown, so it only fills gaps. */
  function forget(id: OverlayId) {
    set((state) => ({ overlays: state.overlays.filter((overlay) => overlay.id !== id) }));
  }

  return {
    overlays: [],
    previewId: undefined,
    replaceAll: (overlays) => set({ overlays }),
    setPreviewId: (previewId) => set({ previewId }),
    create: (request) => createOverlay(request),
    update: async (id, patch) => {
      try {
        await updateOverlay(id, patch);
        return true;
      } catch (error) {
        if (errorCode(error) === "notFound") forget(id);
        showToast({
          tone: "error",
          title: "The overlay could not be changed",
          description: describeError(error),
        });
        return false;
      }
    },
    duplicate: async (id) => {
      const original = get().overlays.find((overlay) => overlay.id === id);
      if (!original) return undefined;
      const { config } = original;
      try {
        const copy = await createOverlay({
          target: config.source.target,
          ...(config.crop ? { crop: config.crop } : {}),
          frame: {
            ...config.frame,
            x: config.frame.x + DUPLICATE_OFFSET,
            y: config.frame.y + DUPLICATE_OFFSET,
          },
          name: copyName(config.name),
          opacityPercent: config.opacityPercent,
          clickThrough: config.clickThrough,
          alwaysOnTop: config.alwaysOnTop,
          refreshRate: config.refreshRate,
          showCursor: config.showCursor,
          excludeFromCapture: config.excludeFromCapture,
          visible: config.visible,
          style: config.style,
          view: config.view,
          aspectLocked: config.aspectLocked,
          snap: config.snap,
          showControls: config.showControls,
          sensitive: config.sensitive,
        });
        return copy.id;
      } catch (error) {
        showToast({
          tone: "error",
          title: "The overlay could not be duplicated",
          description: describeError(error),
        });
        return undefined;
      }
    },
    reconnect: async (id, target) => {
      try {
        await reconnectOverlay(id, target);
      } catch (error) {
        if (errorCode(error) === "notFound") forget(id);
        throw error;
      }
    },
    remove: async (id) => {
      try {
        await closeOverlay(id);
        return true;
      } catch (error) {
        // Already gone is what was asked for.
        if (errorCode(error) === "notFound") {
          forget(id);
          return true;
        }
        showToast({
          tone: "error",
          title: "The overlay could not be removed",
          description: describeError(error),
        });
        return false;
      }
    },
  };
});

/** The user's overlays, oldest first: everything but the capture preview. */
export function useOverlayList(): OverlayInfo[] {
  return useOverlaysStore(
    useShallow((store) =>
      store.previewId === undefined
        ? store.overlays
        : store.overlays.filter((overlay) => overlay.id !== store.previewId),
    ),
  );
}
