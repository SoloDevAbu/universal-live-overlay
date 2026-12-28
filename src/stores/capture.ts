/**
 * What can be captured: the system's abilities, the permission, and the
 * windows and monitors that exist right now.
 *
 * The native side sends no event when a window opens or closes, so the list
 * is asked for each time the capture screen opens and when the user asks.
 * Window titles are shown but never logged.
 */
import { create } from "zustand";
import type { ErrorCode } from "@/ipc/bindings/ErrorCode";
import {
  type CaptureStatus,
  getCaptureStatus,
  listSources,
  requestCapturePermission,
  requestInputPermission,
  type SourceList,
} from "@/ipc/commands";
import { describeError, errorCode } from "@/lib/errors";

export type SourcesState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready" }
  | { status: "error"; code: ErrorCode | undefined; message: string };

interface CaptureStore {
  /** `undefined` until the native side has answered once. */
  status: CaptureStatus | undefined;
  sources: SourceList;
  sourcesState: SourcesState;
  /** True once the system prompt was asked for in this session and the answer was still no. */
  permissionRefused: boolean;
  loadStatus: () => Promise<void>;
  /**
   * Asks for the current windows and monitors. The last list stays visible
   * meanwhile, and so does a missing permission: its instructions must not
   * vanish under the user's hands each time the app looks again.
   */
  refreshSources: () => Promise<void>;
  /** Shows the system's permission prompt. Call only from a button the user pressed. */
  requestPermission: () => Promise<void>;
  /**
   * Has the system ask for the permission interactive mode needs. Call only
   * from a button the user pressed. What came of it is in `status`.
   */
  requestInputPermission: () => Promise<void>;
}

const NO_SOURCES: SourceList = { monitors: [], windows: [] };

// Only the newest request may fill the list: a slow earlier answer is out of date.
let newestRefresh = 0;

export const useCaptureStore = create<CaptureStore>()((set, get) => ({
  status: undefined,
  sources: NO_SOURCES,
  sourcesState: { status: "idle" },
  permissionRefused: false,
  loadStatus: async () => {
    try {
      set({ status: await getCaptureStatus() });
    } catch {
      // Stays unknown: the screens then offer nothing that depends on it.
    }
  },
  refreshSources: async () => {
    const mine = ++newestRefresh;
    const last = get().sourcesState;
    if (!(last.status === "error" && last.code === "permissionDenied")) {
      set({ sourcesState: { status: "loading" } });
    }
    try {
      const sources = await listSources();
      if (mine === newestRefresh) set({ sources, sourcesState: { status: "ready" } });
    } catch (error) {
      if (mine !== newestRefresh) return;
      set({
        sources: NO_SOURCES,
        sourcesState: {
          status: "error",
          code: errorCode(error),
          message: describeError(error, "The list of windows and displays could not be read."),
        },
      });
    }
    // A refused list is how a missing permission first shows, so the status is read again.
    await get().loadStatus();
  },
  requestPermission: async () => {
    try {
      const permission = await requestCapturePermission();
      set({ permissionRefused: permission === "denied" });
    } catch {
      set({ permissionRefused: true });
    }
    await get().refreshSources();
  },
  requestInputPermission: async () => {
    try {
      await requestInputPermission();
    } catch {
      // The status read next says that it is still missing.
    }
    await get().loadStatus();
  },
}));
