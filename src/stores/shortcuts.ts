/** Keyboard shortcut assignments. Local until the shortcut commands exist. */
import { create } from "zustand";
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
  assign: (actionId: string, shortcut: Shortcut | null) => void;
  resetAll: () => void;
}

export const useShortcutsStore = create<ShortcutsStore>()((set) => ({
  bindings: defaultBindings(),
  assign: (actionId, shortcut) =>
    set((state) => ({ bindings: { ...state.bindings, [actionId]: shortcut } })),
  resetAll: () => set({ bindings: defaultBindings() }),
}));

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
