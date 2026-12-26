/**
 * The overlays that currently exist.
 *
 * The native engine will own this list and send it with the
 * "overlays:changed" event (see ipc/events.ts); `replaceAll` is what that
 * subscription calls. Until the engine exists the actions change the local
 * copy directly, so the screens are fully usable against sample data.
 */
import { create } from "zustand";
import type { Overlay } from "@/ipc/models";

interface OverlaysStore {
  overlays: Overlay[];
  replaceAll: (overlays: Overlay[]) => void;
  update: (id: string, patch: Partial<Omit<Overlay, "id">>) => void;
  duplicate: (id: string) => string | undefined;
  remove: (id: string) => void;
}

export const useOverlaysStore = create<OverlaysStore>()((set, get) => ({
  overlays: [],
  replaceAll: (overlays) => set({ overlays }),
  update: (id, patch) =>
    set((state) => ({
      overlays: state.overlays.map((overlay) =>
        overlay.id === id ? { ...overlay, ...patch } : overlay,
      ),
    })),
  duplicate: (id) => {
    const source = get().overlays.find((overlay) => overlay.id === id);
    if (!source) return undefined;
    const copy: Overlay = {
      ...source,
      id: crypto.randomUUID(),
      name: `${source.name} copy`,
    };
    set((state) => {
      const index = state.overlays.findIndex((overlay) => overlay.id === id);
      const overlays = [...state.overlays];
      overlays.splice(index + 1, 0, copy);
      return { overlays };
    });
    return copy.id;
  },
  remove: (id) =>
    set((state) => ({ overlays: state.overlays.filter((overlay) => overlay.id !== id) })),
}));
