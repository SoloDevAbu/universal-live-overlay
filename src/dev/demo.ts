/**
 * Lets the screens run in a plain browser: the commands are answered from
 * memory, with a few overlays and layouts already there. Loaded only in
 * development, by opening the app with "?demo" (see main.tsx), so none of it
 * is part of a release build. Add "&platform=macos", "&permission=denied",
 * "&tier=free" or "&storage=recoveredFromCorruption" to see those states.
 */
import { invoke } from "@tauri-apps/api/core";
import type { AppInfo, PermissionState, StorageStatus } from "@/ipc/commands";
import { useLayoutsStore } from "@/stores/layouts";
import { installFakeBackend, SAMPLE_SOURCES } from "./fakeBackend";

export function loadDemoData(): void {
  const params = new URLSearchParams(window.location.search);
  const platform = (params.get("platform") ?? "windows") as AppInfo["platform"];
  const permission = (params.get("permission") ?? "granted") as PermissionState;
  const health = (params.get("storage") ?? "ok") as StorageStatus["health"];
  const empty = params.has("empty");
  const tier = params.get("tier") === "free" ? "free" : "pro";

  const backend = installFakeBackend({
    appInfo: { platform, arch: platform === "macos" ? "aarch64" : "x86_64" },
    permission,
    tier,
    capture: { canExcludeFromCapture: platform !== "macos" },
    storage: { health, persistent: !health.startsWith("temporary") },
    sources: empty ? { monitors: SAMPLE_SOURCES.monitors, windows: [] } : SAMPLE_SOURCES,
  });
  if (empty) return;

  // Created through the stand-in's own commands, so they behave like any overlay.
  void (async () => {
    await invoke("overlay_create", {
      request: { target: { kind: "window", id: 101 }, name: "Tutorial video" },
    });
    await invoke("overlay_create", {
      request: {
        target: { kind: "monitor", id: 2 },
        crop: { x: 0, y: 760, width: 960, height: 320 },
        name: "Build output",
        opacityPercent: 80,
        clickThrough: true,
        refreshRate: "fps15",
      },
    });
    await invoke("overlay_create", {
      request: { target: { kind: "window", id: 103 }, name: "Design reference" },
    });
    await invoke("overlay_update", { id: 3, patch: { frozen: true } });
    await invoke("overlay_create", {
      request: {
        target: { kind: "monitor", id: 2 },
        name: "Stock chart",
        opacityPercent: 90,
        alwaysOnTop: false,
        refreshRate: "fps60",
      },
    });
    await backend.loseSource(4);
    backend.calls.length = 0;
  })().catch(() => {
    // With the permission refused there are simply no overlays.
  });

  useLayoutsStore.getState().replaceAll([
    { id: "layout-1", name: "Coding", overlayCount: 2, updatedAt: "2026-12-20T09:30:00Z" },
    { id: "layout-2", name: "Trading desk", overlayCount: 4, updatedAt: "2026-12-12T16:05:00Z" },
    { id: "layout-3", name: "Design review", overlayCount: 1, updatedAt: "2026-11-28T11:45:00Z" },
  ]);
}
