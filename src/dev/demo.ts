/**
 * Lets the screens run in a plain browser: the commands are answered from
 * memory, with a few overlays and layouts already there. Loaded only in
 * development, by opening the app with "?demo" (see main.tsx), so none of it
 * is part of a release build. Add "&platform=macos", "&permission=denied",
 * "&tier=free", "&storage=recoveredFromCorruption", "&introduction",
 * "&update=available" (or another stage), "&agents" or "&consent" to see
 * those states.
 */
import { invoke } from "@tauri-apps/api/core";
import type { AgentActivity } from "@/ipc/bindings/AgentActivity";
import type { AppInfo, PermissionState, StorageStatus, UpdateStatus } from "@/ipc/commands";
import { INTRODUCED_HINT_KEY } from "@/stores/onboarding";
import { installFakeBackend, SAMPLE_SOURCES } from "./fakeBackend";

export function loadDemoData(): void {
  const params = new URLSearchParams(window.location.search);
  const platform = (params.get("platform") ?? "windows") as AppInfo["platform"];
  const permission = (params.get("permission") ?? "granted") as PermissionState;
  const health = (params.get("storage") ?? "ok") as StorageStatus["health"];
  const empty = params.has("empty");
  const tier = params.get("tier") === "free" ? "free" : "pro";

  const stage = params.get("update") as UpdateStatus["stage"] | null;
  // The page may have been opened before with the introduction finished.
  if (params.has("introduction")) localStorage.removeItem(INTRODUCED_HINT_KEY);

  const backend = installFakeBackend({
    introduced: !params.has("introduction"),
    updates: stage
      ? {
          stage,
          update: { version: "0.2.0", notes: "Overlays open faster.\nFixes for two displays." },
          progressPercent: stage === "downloading" ? 40 : null,
        }
      : {},
    appInfo: { platform, arch: platform === "macos" ? "aarch64" : "x86_64" },
    permission,
    tier,
    settings: { agentControl: params.has("agents") || params.has("consent") },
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
    await invoke("layout_save", { name: "Coding", overlays: [1, 2] });
    await invoke("layout_save", { name: "Trading desk", overlays: [1, 2, 3, 4] });
    await invoke("layout_save", { name: "Design review", overlays: [3] });
    await backend.loseSource(4);
    if (params.has("agents")) {
      const now = Math.floor(Date.now() / 1000);
      const did = (
        id: number,
        deed: AgentActivity["deed"],
        subject: string | null,
        outcome: AgentActivity["outcome"],
      ) => ({ id, at: now - 600 + id * 60, agent: "Claude Code", deed, subject, outcome });
      await invoke("agent_add", { name: "Claude Code" });
      await invoke("agent_add", { name: "Build helper" });
      await backend.setAgents({
        paused: params.get("agents") === "paused",
        agents: backend.agents().agents.map((agent, index) => ({
          ...agent,
          connected: index === 0,
          lastSeenAt: index === 0 ? now : null,
          mayReadTitles: index === 0,
        })),
        activity: [
          did(5, "deleteLayout", "Trading desk", "refused"),
          did(4, "changeOverlay", "Tutorial video", "allowed"),
          did(3, "createOverlay", null, "blocked"),
          did(2, "createOverlay", "Build output", "done"),
          did(1, "readTitles", null, "allowed"),
        ],
      });
    }
    if (params.has("consent")) {
      await backend.askForConsent({
        appName: "Browser",
        reasons: ["clickThrough", "visibleInCaptures"],
      });
    }
    backend.calls.length = 0;
  })().catch(() => {
    // With the permission refused there are simply no overlays.
  });
}
