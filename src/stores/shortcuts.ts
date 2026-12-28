/**
 * Keyboard shortcut assignments.
 *
 * The native side owns them: it stores the choices, registers them with the
 * system and decides conflicts. This store holds a copy for the screen and
 * passes changes on. Outside the desktop app (a browser during development)
 * there is nothing to pass them to, so they change the copy only.
 */
import { create } from "zustand";
import {
  listShortcuts,
  resetAllShortcuts,
  resetShortcut,
  type ShortcutInfo,
  type ShortcutStatus,
  setShortcut,
  setShortcutRecording,
} from "@/ipc/commands";
import { onIpcEvent } from "@/ipc/events";
import type { Shortcut } from "@/lib/shortcut";

export interface ShortcutAction {
  id: string;
  label: string;
  description: string;
}

/** App-wide actions, in the order the screen lists them. The first is the emergency action. */
export const GLOBAL_ACTIONS: readonly ShortcutAction[] = [
  {
    id: "emergency",
    label: "Emergency recovery",
    description: "Turns off click-through everywhere and hides every overlay.",
  },
  {
    id: "toggleAll",
    label: "Hide or show all overlays",
    description: "Hides every overlay, or brings them back.",
  },
  {
    id: "newCapture",
    label: "New capture",
    description: "Opens the capture selector.",
  },
  {
    id: "toggleClickThrough",
    label: "Toggle click-through",
    description: "For the overlay under the pointer.",
  },
  {
    id: "toggleFreeze",
    label: "Freeze or resume",
    description: "For the overlay under the pointer.",
  },
];

export const EMERGENCY_ACTION_ID = "emergency";

/** The id under which an overlay's own hide / show shortcut is stored. */
export function overlayActionId(overlayId: string): string {
  return `overlay:${overlayId}:toggle`;
}

/**
 * The built-in shortcuts, as `ulo_core::shortcuts` defines them. Shown until
 * the native side has answered, and used on their own outside the desktop app.
 */
export function defaultBindings(): Record<string, Shortcut | null> {
  // Ctrl+Alt+Shift (Control+Option+Shift on macOS) is rarely taken by other apps.
  const base = "Ctrl+Alt+Shift";
  return {
    emergency: `${base}+Backspace`,
    toggleAll: `${base}+H`,
    newCapture: `${base}+N`,
    toggleClickThrough: `${base}+T`,
    toggleFreeze: `${base}+F`,
  };
}

interface ShortcutsStore {
  /** Action id to shortcut. Null or missing means no shortcut is assigned. */
  bindings: Record<string, Shortcut | null>;
  /**
   * Action id to whether its shortcut works. "unavailable" means the system
   * refused it, usually because another program uses it. Empty until the
   * native side has answered.
   */
  statuses: Record<string, ShortcutStatus>;
  /** The shortcuts could not be read: the defaults on screen are a guess. */
  unreadable: boolean;
  /** Takes over the list the native side sent. */
  replaceAll: (shortcuts: ShortcutInfo[]) => void;
  /**
   * Asks for the current list and follows later changes. Returns a function
   * that stops following. Does nothing outside the desktop app.
   */
  follow: () => () => void;
  /**
   * Gives an action a shortcut, or none with null. With `takeOver`, another
   * action that has the shortcut loses it. Rejects with a `CommandError`
   * and changes nothing when the native side refuses.
   */
  assign: (actionId: string, shortcut: Shortcut | null, takeOver?: boolean) => Promise<void>;
  /** Puts one action back to its default. Rejects when another action has those keys now. */
  reset: (actionId: string) => Promise<void>;
  resetAll: () => Promise<void>;
}

/** False in a plain browser (frontend development) and in tests without a mocked IPC. */
function hasNativeSide(): boolean {
  return "__TAURI_INTERNALS__" in window;
}

export const useShortcutsStore = create<ShortcutsStore>()((set, get) => ({
  bindings: defaultBindings(),
  statuses: {},
  unreadable: false,
  replaceAll: (shortcuts) =>
    set({
      unreadable: false,
      bindings: Object.fromEntries(shortcuts.map((info) => [info.action, info.accelerator])),
      statuses: Object.fromEntries(shortcuts.map((info) => [info.action, info.status])),
    }),
  follow: () => {
    if (!hasNativeSide()) return () => {};
    // An event that arrives before the answer is newer than it and wins.
    let current = true;
    let heardEvent = false;
    const stopListening = onIpcEvent("shortcuts:changed", (shortcuts) => {
      heardEvent = true;
      get().replaceAll(shortcuts);
    });
    listShortcuts().then(
      (shortcuts) => {
        if (current && !heardEvent) get().replaceAll(shortcuts);
      },
      () => {
        // The defaults stay on screen, with a word that they may be wrong.
        if (current && !heardEvent) set({ unreadable: true });
      },
    );
    return () => {
      current = false;
      stopListening();
    };
  },
  assign: async (actionId, shortcut, takeOver = false) => {
    if (hasNativeSide()) {
      get().replaceAll(await setShortcut(actionId, shortcut, takeOver));
      return;
    }
    set((state) => {
      const bindings = { ...state.bindings };
      const holder = shortcut ? findConflict(bindings, shortcut, actionId) : undefined;
      if (holder && takeOver) bindings[holder] = null;
      bindings[actionId] = shortcut;
      return { bindings };
    });
  },
  reset: async (actionId) => {
    if (hasNativeSide()) {
      get().replaceAll(await resetShortcut(actionId));
      return;
    }
    set((state) => ({
      bindings: { ...state.bindings, [actionId]: defaultBindings()[actionId] ?? null },
    }));
  },
  resetAll: async () => {
    if (hasNativeSide()) {
      get().replaceAll(await resetAllShortcuts());
      return;
    }
    set({ bindings: defaultBindings(), statuses: {} });
  },
}));

/** The native side stops recording by itself after a minute, so it is asked again before that. */
const RECORDING_RENEWAL_MS = 30_000;

/**
 * For the shortcut editor while it waits for keys. A combination that is
 * already one of the app's shortcuts is taken by the system before the
 * window sees the key press; this hands such presses to `onPressed` instead
 * of running their actions. Returns a function that ends it. Does nothing
 * outside the desktop app, where every key reaches the window.
 */
export function recordShortcuts(onPressed: (shortcut: Shortcut) => void): () => void {
  if (!hasNativeSide()) return () => {};
  const ask = (active: boolean) => {
    setShortcutRecording(active).catch(() => {
      // Without it the editor still records every key that is not taken.
    });
  };
  // Only while the user is looking at the editor. In the background the
  // keys must do their work, the emergency shortcut above all; the native
  // side ends recording on its own when the window loses focus.
  const start = () => ask(true);
  const stop = () => ask(false);
  if (document.hasFocus()) start();
  window.addEventListener("focus", start);
  window.addEventListener("blur", stop);
  const renewal = setInterval(() => {
    if (document.hasFocus()) start();
  }, RECORDING_RENEWAL_MS);
  const stopListening = onIpcEvent("shortcuts:recorded", onPressed);
  return () => {
    clearInterval(renewal);
    window.removeEventListener("focus", start);
    window.removeEventListener("blur", stop);
    stopListening();
    stop();
  };
}

/** The action that already uses `shortcut`, other than `exceptActionId`. */
export function findConflict(
  bindings: Record<string, Shortcut | null>,
  shortcut: Shortcut,
  exceptActionId: string,
): string | undefined {
  return Object.keys(bindings).find(
    (actionId) => actionId !== exceptActionId && bindings[actionId] === shortcut,
  );
}
