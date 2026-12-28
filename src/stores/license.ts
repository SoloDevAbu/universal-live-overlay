/**
 * What this copy of the app includes: the free version, or Pro with a key.
 *
 * The native side decides it and refuses whatever the tier leaves out. The
 * screens only use this to say so before the user tries. Until the answer
 * has arrived everything counts as included, so a paying user never sees a
 * lock flash by.
 */
import { create } from "zustand";
import type { Feature } from "@/ipc/bindings/Feature";
import {
  activateLicense,
  getLicenseStatus,
  type LicenseStatus,
  removeLicense,
} from "@/ipc/commands";
import { describeError } from "@/lib/errors";
import { showToast } from "./toasts";

interface LicenseStore {
  /** `undefined` until the native side has answered once. */
  status: LicenseStatus | undefined;
  load: () => Promise<void>;
  /** Rejects with the command's error when the key is not accepted. */
  activate: (key: string) => Promise<void>;
  /** Resolves with whether the key is off this device; the user has been told when it is not. */
  remove: () => Promise<boolean>;
}

// A first answer that arrives after the user has entered or removed a key is out of date.
let newestRequest = 0;

export const useLicenseStore = create<LicenseStore>()((set) => ({
  status: undefined,
  load: async () => {
    const mine = ++newestRequest;
    try {
      const status = await getLicenseStatus();
      if (mine === newestRequest) set({ status });
    } catch {
      // Stays unknown: nothing is shown as locked, and the native side still
      // refuses what is not included.
    }
  },
  activate: async (key) => {
    const status = await activateLicense(key);
    newestRequest += 1;
    set({ status });
  },
  remove: async () => {
    try {
      const status = await removeLicense();
      newestRequest += 1;
      set({ status });
      return true;
    } catch (error) {
      showToast({
        tone: "error",
        title: "The license key could not be removed",
        description: describeError(error),
      });
      return false;
    }
  },
}));

/** Whether the user's version includes `feature`. */
export function useIncludes(feature: Feature): boolean {
  return useLicenseStore((store) => store.status?.capabilities.features.includes(feature) ?? true);
}

/** How many overlays the user may have at once. `null` means no limit. */
export function useMaxOverlays(): number | null {
  return useLicenseStore((store) => store.status?.capabilities.maxOverlays ?? null);
}
