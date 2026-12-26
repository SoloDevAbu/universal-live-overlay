/**
 * App settings.
 *
 * State pattern used by every store: the store is the only owner of its data
 * and the only caller of IPC for it. Components read with a selector and call
 * the store's actions.
 *
 * Until the settings commands from the storage phase are wired in, settings
 * are kept in the webview's local storage so choices survive a restart.
 */
import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import { DEFAULT_SETTINGS, type Settings } from "@/ipc/models";

interface SettingsStore {
  settings: Settings;
  update: (patch: Partial<Settings>) => void;
  reset: () => void;
}

export const SETTINGS_STORAGE_KEY = "ulo.settings";

export const useSettingsStore = create<SettingsStore>()(
  persist(
    (set) => ({
      settings: DEFAULT_SETTINGS,
      update: (patch) => set((state) => ({ settings: { ...state.settings, ...patch } })),
      reset: () => set({ settings: DEFAULT_SETTINGS }),
    }),
    {
      name: SETTINGS_STORAGE_KEY,
      storage: createJSONStorage(() => localStorage),
      partialize: (state) => ({ settings: state.settings }),
      // Stored data can be older than the current shape, or damaged: defaults
      // fill whatever is missing.
      merge: (persisted, current) => {
        const stored = (persisted as { settings?: Partial<Settings> } | null)?.settings;
        return {
          ...current,
          settings:
            stored && typeof stored === "object"
              ? { ...DEFAULT_SETTINGS, ...stored }
              : DEFAULT_SETTINGS,
        };
      },
    },
  ),
);
