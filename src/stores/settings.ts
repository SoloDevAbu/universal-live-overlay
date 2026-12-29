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
  agentControl: false,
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

type Change = { kind: "patch"; patch: SettingsPatch } | { kind: "reset" };

// A load that is answered after a newer change must not put older values on screen.
let newestRequest = 0;

export const useSettingsStore = create<SettingsStore>()((set, get) => {
  function show(settings: Settings) {
    writeAppearanceHint(settings.appearance);
    set({ settings, status: "ready" });
  }

  // Changes are sent one at a time, in the order they were made. The native
  // side runs commands on several threads, so two requests under way together
  // could be saved in the other order, and a dragged slider would end up
  // stored at a value it only passed through. Changes made while one is
  // being saved are merged and sent as the next one.
  const waiting: Change[] = [];
  let sending: Promise<boolean> | undefined;

  async function sendAll(): Promise<boolean> {
    let allSaved = true;
    for (let change = waiting.shift(); change; change = waiting.shift()) {
      newestRequest += 1;
      try {
        const saved =
          change.kind === "reset" ? await resetSettings() : await updateSettings(change.patch);
        // With more changes waiting, what is on screen is already newer than this answer.
        if (waiting.length === 0) show(saved);
      } catch (error) {
        allSaved = false;
        waiting.length = 0;
        showToast({
          tone: "error",
          title:
            change.kind === "reset"
              ? "The settings could not be reset"
              : "The setting could not be saved",
          description: describeError(error),
        });
        try {
          show(await getSettings());
        } catch {
          // The values on screen stay as they are; the toast has said why.
        }
      }
    }
    return allSaved;
  }

  function save(change: Change): Promise<boolean> {
    const last = waiting.at(-1);
    if (change.kind === "patch" && last?.kind === "patch") {
      last.patch = { ...last.patch, ...change.patch };
    } else {
      waiting.push(change);
    }
    sending ??= sendAll().finally(() => {
      sending = undefined;
    });
    return sending;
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
      return save({ kind: "patch", patch });
    },
    reset: () => {
      set((state) => ({
        settings: { ...DEFAULT_SETTINGS, appearance: state.settings.appearance },
      }));
      return save({ kind: "reset" });
    },
  };
});
