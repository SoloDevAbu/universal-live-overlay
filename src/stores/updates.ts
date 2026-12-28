/**
 * New versions of the app. The native side looks for them, downloads them and
 * sends its status after every change; the actions here only ask. It goes
 * online only while "Check for updates" is on.
 */
import { create } from "zustand";
import {
  checkForUpdate,
  downloadUpdate,
  getUpdateStatus,
  installUpdate,
  isCommandError,
  type UpdateStatus,
} from "@/ipc/commands";
import { onIpcEvent } from "@/ipc/events";
import { showToast } from "./toasts";

interface UpdatesStore {
  /** `undefined` until the native side has answered once. */
  status: UpdateStatus | undefined;
  /** What the user put off with "Later", so the banner does not come back for it. */
  putOff: string | undefined;
  replace: (status: UpdateStatus) => void;
  /** Asks for the status and follows later changes. Returns a function that stops following. */
  follow: () => () => void;
  check: () => Promise<void>;
  download: () => Promise<void>;
  /** Ends the app when it works. */
  install: () => Promise<void>;
  putOffCurrent: () => void;
}

/**
 * What "Later" applies to: this version, once it is downloaded that again,
 * and a failure of what the user asked for, which they have to hear about.
 */
export function bannerKey(status: UpdateStatus): string | undefined {
  if (!status.update && status.problem !== "appDisplaced") return undefined;
  const ready = status.stage === "ready" || status.stage === "installing";
  return [status.update?.version, ready ? "ready" : "available", status.problem].join(":");
}

/** Said once, in the first moments after an update. */
function reportLastUpdate(status: UpdateStatus) {
  if (status.updatedFrom) {
    showToast({ tone: "success", title: "The app was updated" });
  } else if (status.problem === "installFailed") {
    showToast({
      tone: "error",
      title: "The update was not installed",
      description: "You still have the version from before. You can try again under Settings.",
    });
  }
}

export const useUpdatesStore = create<UpdatesStore>()((set, get) => {
  async function ask(title: string, work: () => Promise<UpdateStatus>) {
    try {
      const status = await work();
      // Events that are newer than this answer may have arrived first, so
      // it only counts when there is nothing yet.
      if (!get().status) get().replace(status);
    } catch (error) {
      showToast({
        tone: "error",
        title,
        ...(isCommandError(error) ? { description: error.message } : {}),
      });
    }
  }

  return {
    status: undefined,
    putOff: undefined,
    replace: (status) => set({ status }),
    follow: () => {
      // An event that arrives before the answer is newer than it and wins.
      let current = true;
      let heardEvent = false;
      const stopListening = onIpcEvent("updates:changed", (status) => {
        heardEvent = true;
        get().replace(status);
      });
      getUpdateStatus().then(
        (status) => {
          if (!current) return;
          reportLastUpdate(status);
          if (!heardEvent) get().replace(status);
        },
        () => {
          // Unknown: nothing is offered.
        },
      );
      return () => {
        current = false;
        stopListening();
      };
    },
    check: () => ask("The app could not look for updates", checkForUpdate),
    download: () => ask("The update could not be downloaded", downloadUpdate),
    install: () => ask("The update could not be installed", installUpdate),
    putOffCurrent: () => {
      const { status } = get();
      if (status) set({ putOff: bannerKey(status) });
    },
  };
});
