/**
 * App settings.
 *
 * State pattern used by every store: the store is the only owner of its data
 * and the only caller of IPC for it. Components read with a selector and call
 * the store's actions.
 *
 * The database on the native side owns the settings. A change shows at once
 * and is then saved; when saving fails the stored values are shown again and
 * the user is told.
 */
import { create } from "zustand";
import {
  getSettings,
  resetSettings,
  type Settings,
  type SettingsPatch,
  updateSettings,
} from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { showToast } from "./toasts";

/** What the screens show until the stored settings have arrived. Mirrors the native defaults. */
export const DEFAULT_SETTINGS: Settings = {
  appearance: "system",
  defaultRefreshRate: "fps30",
  adaptiveRefresh: true,
  resolutionScalePercent: 100,
  defaultOpacityPercent: 100,
  snappingEnabled: true,
  snapDistancePx: 12,
  excludeOverlaysFromCapture: false,
  launchAtStartup: false,
  startMinimized: false,
  restoreLastLayout: false,
  closeToTray: true,
  checkForUpdates: true,
};

/**
 * The appearance is also remembered in the webview, only so the first paint
 * of the next start has the right colours before the database has answered.
 */
export const APPEARANCE_HINT_KEY = "ulo.appearance";

export function readAppearanceHint(): Settings["appearance"] {
  try {
    const stored = localStorage.getItem(APPEARANCE_HINT_KEY);
    return stored === "light" || stored === "dark" ? stored : "system";
  } catch {
    return "system";
  }
}

function writeAppearanceHint(appearance: Settings["appearance"]): void {
  try {
    localStorage.setItem(APPEARANCE_HINT_KEY, appearance);
  } catch {
    // Only a hint: without it the first paint follows the system.
  }
}

export type SettingsStatus = "idle" | "loading" | "ready" | "error";

interface SettingsStore {
  settings: Settings;
  status: SettingsStatus;
  /** Fetches the stored settings unless they are loaded or on their way. */
  load: () => Promise<void>;
  /** Both resolve with whether the change was saved; the user has been told when it was not. */
  update: (patch: SettingsPatch) => Promise<boolean>;
  reset: () => Promise<boolean>;
}

// Answers can arrive out of order while a slider is dragged. Only the answer
// to the newest request may replace what is shown.
let newestRequest = 0;

export const useSettingsStore = create<SettingsStore>()((set, get) => {
  function show(settings: Settings) {
    writeAppearanceHint(settings.appearance);
    set({ settings, status: "ready" });
  }

  async function save(request: () => Promise<Settings>, failure: string) {
    const mine = ++newestRequest;
    try {
      const saved = await request();
      if (mine === newestRequest) show(saved);
      return true;
    } catch (error) {
      if (mine !== newestRequest) return false;
      showToast({ tone: "error", title: failure, description: describeError(error) });
      try {
        const stored = await getSettings();
        if (mine === newestRequest) show(stored);
      } catch {
        // The values on screen stay as they are; the toast has said why.
      }
      return false;
    }
  }

  return {
    settings: { ...DEFAULT_SETTINGS, appearance: readAppearanceHint() },
    status: "idle",
    load: async () => {
      const { status } = get();
      if (status === "loading" || status === "ready") return;
      set({ status: "loading" });
      const mine = ++newestRequest;
      try {
        const stored = await getSettings();
        if (mine === newestRequest) show(stored);
        else set({ status: "ready" });
      } catch {
        if (get().status === "loading") set({ status: "error" });
      }
    },
    update: (patch) => {
      set((state) => ({ settings: { ...state.settings, ...patch } }));
      return save(() => updateSettings(patch), "The setting could not be saved");
    },
    reset: () => {
      set((state) => ({
        settings: { ...DEFAULT_SETTINGS, appearance: state.settings.appearance },
      }));
      return save(resetSettings, "The settings could not be reset");
    },
  };
});
