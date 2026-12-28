/**
 * Saved layouts.
 *
 * The native side owns them and sends the whole list with the
 * "layouts:changed" event after every change. The actions here only ask; what
 * the screens show always comes back through the event.
 */
import { create } from "zustand";
import {
  deleteLayout,
  type LayoutInfo,
  type LayoutRestoreResult,
  listLayouts,
  type OverlayId,
  renameLayout,
  reorderLayouts,
  restoreLayout,
  saveLayout,
  updateLayout,
  wereLayoutsLeftClosed,
} from "@/ipc/commands";
import { onIpcEvent } from "@/ipc/events";
import { describeError, errorCode } from "@/lib/errors";
import { overlayCountText } from "@/lib/format";
import { showToast } from "./toasts";

/** The database's own limit for a layout name. */
export const LAYOUT_NAME_MAX_LENGTH = 80;

interface LayoutsStore {
  /** In the user's order. */
  layouts: LayoutInfo[];
  /** The list could not be read, so an empty one says nothing. */
  unreadable: boolean;
  /** The app did not open the last layout, because it ended the last time it did. */
  leftClosed: boolean;
  /** The user has read that. */
  acknowledgeLeftClosed: () => void;
  /** Asks for the list again after that. */
  reload: () => Promise<void>;
  replaceAll: (layouts: LayoutInfo[]) => void;
  /** Asks for the list and follows later changes. Returns a function that stops following. */
  follow: () => () => void;
  /** Saves the overlays as a new layout. Rejects with the command's error. */
  save: (name: string, overlays: OverlayId[]) => Promise<void>;
  /** Rejects with the command's error. */
  rename: (id: number, name: string) => Promise<void>;
  // The ones below tell the user when they fail and resolve with whether they worked.
  /** Replaces what a layout holds with these overlays. */
  update: (id: number, overlays: OverlayId[]) => Promise<boolean>;
  /** Moves a layout one place up (-1) or down (1). */
  move: (id: number, by: -1 | 1) => Promise<boolean>;
  remove: (id: number) => Promise<boolean>;
  /** Opens a layout's overlays and tells the user what came of it. */
  restore: (layout: LayoutInfo, keepOpen: boolean) => Promise<boolean>;
}

/** What the user should know about a restored layout besides that it is open. */
export function restoreNotes({ waiting, failed, shortcutsLost }: LayoutRestoreResult): string {
  const notes: string[] = [];
  if (waiting > 0) {
    notes.push(
      waiting === 1
        ? "1 overlay waits for its window or display. You can choose it under Overlays."
        : `${waiting} overlays wait for their window or display. You can choose it under Overlays.`,
    );
  }
  if (failed > 0) notes.push(`${overlayCountText(failed)} could not be opened.`);
  if (shortcutsLost > 0) {
    notes.push(`${overlayCountText(shortcutsLost)} lost a shortcut that is in use now.`);
  }
  return notes.join(" ");
}

export const useLayoutsStore = create<LayoutsStore>()((set, get) => {
  async function attempt(title: string, work: () => Promise<unknown>): Promise<boolean> {
    try {
      await work();
      return true;
    } catch (error) {
      showToast({ tone: "error", title, description: describeError(error) });
      return false;
    }
  }

  return {
    layouts: [],
    unreadable: false,
    leftClosed: false,
    acknowledgeLeftClosed: () => set({ leftClosed: false }),
    replaceAll: (layouts) => set({ layouts, unreadable: false }),
    reload: async () => {
      await attempt("The saved layouts could not be read", async () => {
        get().replaceAll(await listLayouts());
      });
    },
    follow: () => {
      // An event that arrives before the answer is newer than it and wins.
      let current = true;
      let heardEvent = false;
      const stopListening = onIpcEvent("layouts:changed", (layouts) => {
        heardEvent = true;
        get().replaceAll(layouts);
      });
      listLayouts().then(
        (layouts) => {
          if (current && !heardEvent) get().replaceAll(layouts);
        },
        (error) => {
          // Outside the desktop app there is nobody to ask, which is no news.
          if (!current || errorCode(error) === undefined) return;
          if (heardEvent) return;
          set({ unreadable: true });
          showToast({ tone: "error", title: "The saved layouts could not be read" });
        },
      );
      // True only once, also when this window is in the background, so it is
      // kept until the user has seen it.
      wereLayoutsLeftClosed().then(
        (leftClosed) => {
          if (leftClosed) set({ leftClosed });
        },
        () => {
          // Outside the desktop app there is nobody to ask.
        },
      );
      return () => {
        current = false;
        stopListening();
      };
    },
    save: async (name, overlays) => {
      await saveLayout(name, overlays);
    },
    rename: async (id, name) => {
      await renameLayout(id, name);
    },
    update: (id, overlays) =>
      attempt("The layout could not be updated", () => updateLayout(id, overlays)),
    move: async (id, by) => {
      const ids = get().layouts.map((layout) => layout.id);
      const from = ids.indexOf(id);
      const to = from + by;
      if (from < 0 || to < 0 || to >= ids.length) return false;
      ids.splice(from, 1);
      ids.splice(to, 0, id);
      return attempt("The layout could not be moved", () => reorderLayouts(ids));
    },
    remove: (id) => attempt("The layout could not be deleted", () => deleteLayout(id)),
    restore: async (layout, keepOpen) => {
      let result: LayoutRestoreResult | undefined;
      const worked = await attempt("The layout could not be restored", async () => {
        result = await restoreLayout(layout.id, keepOpen);
      });
      if (!worked || !result) return false;
      const opened = result.connected + result.waiting;
      const description = restoreNotes(result);
      showToast({
        tone: opened === 0 ? "error" : description === "" ? "success" : "info",
        title:
          opened === 0
            ? `Nothing in "${layout.name}" could be opened`
            : `Restored "${layout.name}"`,
        ...(description === "" ? {} : { description }),
      });
      return opened > 0;
    },
  };
});

/** The layouts as they were last used, the latest first. Never used ones come last. */
export function byLastUse(layouts: readonly LayoutInfo[]): LayoutInfo[] {
  return [...layouts].sort((a, b) => (b.lastUsedAt ?? 0) - (a.lastUsedAt ?? 0));
}
