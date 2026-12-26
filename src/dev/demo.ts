/**
 * Sample data for working on the screens before the native engine exists.
 * Loaded only in development, by opening the app with "?demo" (see main.tsx),
 * so none of it is part of a release build.
 */
import { useLayoutsStore } from "@/stores/layouts";
import { useOverlaysStore } from "@/stores/overlays";
import { useSourcesStore } from "@/stores/sources";

export function loadDemoData(): void {
  useOverlaysStore.getState().replaceAll([
    {
      id: "demo-1",
      name: "Tutorial video",
      sourceKind: "window",
      sourceLabel: "Browser",
      state: "live",
      opacity: 100,
      clickThrough: false,
      alwaysOnTop: true,
      refreshRate: "fps30",
    },
    {
      id: "demo-2",
      name: "Build output",
      sourceKind: "region",
      sourceLabel: "Display 2, 960 × 320",
      state: "live",
      opacity: 80,
      clickThrough: true,
      alwaysOnTop: true,
      refreshRate: "fps15",
    },
    {
      id: "demo-3",
      name: "Design reference",
      sourceKind: "window",
      sourceLabel: "Image viewer",
      state: "frozen",
      opacity: 100,
      clickThrough: false,
      alwaysOnTop: true,
      refreshRate: "fps30",
    },
    {
      id: "demo-4",
      name: "Stock chart",
      sourceKind: "monitor",
      sourceLabel: "Display 2",
      state: "sourceLost",
      opacity: 90,
      clickThrough: false,
      alwaysOnTop: false,
      refreshRate: "fps60",
    },
  ]);
  useLayoutsStore.getState().replaceAll([
    { id: "layout-1", name: "Coding", overlayCount: 2, updatedAt: "2026-12-20T09:30:00Z" },
    { id: "layout-2", name: "Trading desk", overlayCount: 4, updatedAt: "2026-12-12T16:05:00Z" },
    { id: "layout-3", name: "Design review", overlayCount: 1, updatedAt: "2026-11-28T11:45:00Z" },
  ]);
  useSourcesStore.getState().replaceAll([
    { id: "w1", kind: "window", label: "Project notes", detail: "Text editor" },
    { id: "w2", kind: "window", label: "Quarterly report.pdf", detail: "PDF reader" },
    { id: "w3", kind: "window", label: "Terminal", detail: "Terminal" },
    { id: "m1", kind: "monitor", label: "Display 1", detail: "2560 × 1440, main" },
    { id: "m2", kind: "monitor", label: "Display 2", detail: "1920 × 1080" },
  ]);
}
