/**
 * Things that can be captured right now: windows and monitors.
 *
 * Empty until the capture engine can list sources; then `replaceAll` receives
 * the list from the native side. Labels can be window titles, so they are
 * shown but never logged.
 */
import { create } from "zustand";
import type { SourceKind } from "@/ipc/models";

export interface CaptureSource {
  id: string;
  kind: Exclude<SourceKind, "region">;
  label: string;
  /** Secondary line: the application name, or the monitor's resolution. */
  detail: string;
}

interface SourcesStore {
  sources: CaptureSource[];
  replaceAll: (sources: CaptureSource[]) => void;
}

export const useSourcesStore = create<SourcesStore>()((set) => ({
  sources: [],
  replaceAll: (sources) => set({ sources }),
}));
