/**
 * Keeps one native overlay in step with what the capture screen wants to
 * preview. The preview is an ordinary overlay placed over the screen's
 * preview box, so live frames go from the capture to that window on the GPU
 * and never come near the webview.
 *
 * Requests arrive faster than the engine answers (a window being dragged, a
 * crop being typed), so nothing is queued: `set` records the newest wish and
 * one loop works towards it, one engine call at a time.
 */
import type { CaptureTarget } from "@/ipc/bindings/CaptureTarget";
import type { Rect } from "@/ipc/bindings/Rect";
import {
  closeOverlay,
  createOverlay,
  type OverlayId,
  type OverlayInfo,
  type OverlayPatch,
  updateOverlay,
} from "@/ipc/commands";
import { errorCode } from "@/lib/errors";

export interface PreviewSpec {
  target: CaptureTarget;
  /** The part of the source to show. `null` shows all of it. */
  crop: Rect | null;
  /** Where the preview goes, in desktop pixels. */
  frame: Rect;
  visible: boolean;
  opacityPercent: number;
}

export interface PreviewHooks {
  /** The preview overlay now has this id, or there is none. */
  onOverlay: (overlay: OverlayInfo | undefined) => void;
  /** The preview could not be shown. It stays off until `set` is called again. */
  onError: (error: unknown) => void;
}

export const PREVIEW_NAME = "Preview";

function sameTarget(a: CaptureTarget, b: CaptureTarget): boolean {
  return a.kind === b.kind && a.id === b.id;
}

function sameRect(a: Rect | null, b: Rect | null): boolean {
  if (a === null || b === null) return a === b;
  return a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

export class PreviewController {
  private wanted: PreviewSpec | null = null;
  private shown: (PreviewSpec & { id: OverlayId }) | null = null;
  private working = false;

  constructor(private readonly hooks: PreviewHooks) {}

  /** What to show from now on. `null` closes the preview. */
  set(spec: PreviewSpec | null): void {
    this.wanted = spec;
    void this.work();
  }

  /** Whether this overlay is the preview, as far as this side has decided. */
  shows(id: OverlayId): boolean {
    return this.shown?.id === id;
  }

  private async work(): Promise<void> {
    if (this.working) return;
    this.working = true;
    try {
      while (await this.step()) {
        // Each step is one engine call towards the newest wish.
      }
    } finally {
      this.working = false;
    }
  }

  /** Makes one change. Resolves with whether there may be more to do. */
  private async step(): Promise<boolean> {
    const wanted = this.wanted;
    const shown = this.shown;

    if (shown && (!wanted || !sameTarget(wanted.target, shown.target))) {
      this.shown = null;
      try {
        await closeOverlay(shown.id);
      } catch {
        // Already gone is fine.
      }
      // Only now: until the engine has closed it, the overlay still exists.
      this.hooks.onOverlay(undefined);
      return true;
    }
    if (!wanted) return false;

    if (!shown) {
      try {
        const overlay = await createOverlay({
          target: wanted.target,
          ...(wanted.crop ? { crop: wanted.crop } : {}),
          frame: wanted.frame,
          name: PREVIEW_NAME,
          // Not one of the user's overlays: never listed, saved or counted.
          preview: true,
          opacityPercent: wanted.opacityPercent,
          // Clicks and scrolling reach the screen underneath, and the
          // preview never takes focus away from it.
          clickThrough: true,
          alwaysOnTop: true,
          visible: wanted.visible,
        });
        this.shown = { ...wanted, id: overlay.id };
        this.hooks.onOverlay(overlay);
      } catch (error) {
        this.giveUp(wanted, error);
      }
      return true;
    }

    const patch: OverlayPatch = {};
    if (!sameRect(wanted.crop, shown.crop)) patch.crop = wanted.crop;
    if (!sameRect(wanted.frame, shown.frame)) patch.frame = wanted.frame;
    if (wanted.visible !== shown.visible) patch.visible = wanted.visible;
    if (wanted.opacityPercent !== shown.opacityPercent) {
      patch.opacityPercent = wanted.opacityPercent;
    }
    if (Object.keys(patch).length === 0) return false;

    try {
      await updateOverlay(shown.id, patch);
      this.shown = { ...wanted, id: shown.id };
    } catch (error) {
      this.shown = null;
      if (errorCode(error) === "notFound") {
        this.hooks.onOverlay(undefined);
        return true;
      }
      try {
        await closeOverlay(shown.id);
      } catch {
        // Nothing more can be done for it.
      }
      this.hooks.onOverlay(undefined);
      this.giveUp(wanted, error);
    }
    return true;
  }

  /** Stops trying for this wish, so a failure is reported once and not retried in a loop. */
  private giveUp(wanted: PreviewSpec, error: unknown): void {
    // A failure for a wish that has been replaced meanwhile is nobody's news.
    if (this.wanted !== wanted) return;
    this.wanted = null;
    this.hooks.onError(error);
  }
}
