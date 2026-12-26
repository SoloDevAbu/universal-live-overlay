/** Saved layouts. Local until the layouts commands exist (see stores/settings.ts for the pattern). */
import { create } from "zustand";
import type { Layout } from "@/ipc/models";

interface LayoutsStore {
  layouts: Layout[];
  replaceAll: (layouts: Layout[]) => void;
  /** Saves the current overlays as a new layout and returns its id. */
  save: (name: string, overlayCount: number) => string;
  rename: (id: string, name: string) => void;
  remove: (id: string) => void;
}

export const LAYOUT_NAME_MAX_LENGTH = 60;

export const useLayoutsStore = create<LayoutsStore>()((set) => ({
  layouts: [],
  replaceAll: (layouts) => set({ layouts }),
  save: (name, overlayCount) => {
    const layout: Layout = {
      id: crypto.randomUUID(),
      name,
      overlayCount,
      updatedAt: new Date().toISOString(),
    };
    set((state) => ({ layouts: [layout, ...state.layouts] }));
    return layout.id;
  },
  rename: (id, name) =>
    set((state) => ({
      layouts: state.layouts.map((layout) => (layout.id === id ? { ...layout, name } : layout)),
    })),
  remove: (id) => set((state) => ({ layouts: state.layouts.filter((layout) => layout.id !== id) })),
}));
