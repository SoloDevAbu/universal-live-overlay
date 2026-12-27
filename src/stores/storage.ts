/** How the settings database came up, so the user can be told when it did not come up well. */
import { create } from "zustand";
import { acknowledgeStorageRecovery, getStorageStatus, type StorageStatus } from "@/ipc/commands";

interface StorageStore {
  /** `undefined` until the native side has answered. */
  status: StorageStatus | undefined;
  load: () => Promise<void>;
  /**
   * Records that the user has read that their damaged database was replaced,
   * so the next start does not report it again.
   */
  acknowledgeRecovery: () => Promise<void>;
}

export const useStorageStore = create<StorageStore>()((set) => ({
  status: undefined,
  load: async () => {
    try {
      set({ status: await getStorageStatus() });
    } catch {
      // Unknown: nothing is claimed either way.
    }
  },
  acknowledgeRecovery: async () => {
    // The notice closes at once. If recording fails, the next start shows it again, which is the safe side.
    set((state) => (state.status ? { status: { ...state.status, health: "ok" } } : state));
    try {
      set({ status: await acknowledgeStorageRecovery() });
    } catch {
      // See above.
    }
  },
}));
