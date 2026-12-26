/** Static facts about the running app, fetched once from the native side. */
import { create } from "zustand";
import { type AppInfo, getAppInfo, isCommandError } from "@/ipc/commands";

export type AppInfoState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready"; info: AppInfo }
  | { status: "error"; message: string };

interface AppInfoStore {
  state: AppInfoState;
  /** Fetches the details unless they are already loaded or on their way. */
  load: () => Promise<void>;
}

export const useAppInfoStore = create<AppInfoStore>()((set, get) => ({
  state: { status: "idle" },
  load: async () => {
    const { status } = get().state;
    if (status === "loading" || status === "ready") return;
    set({ state: { status: "loading" } });
    try {
      set({ state: { status: "ready", info: await getAppInfo() } });
    } catch (error) {
      const message = isCommandError(error)
        ? error.message
        : "The app details could not be loaded.";
      set({ state: { status: "error", message } });
    }
  },
}));
