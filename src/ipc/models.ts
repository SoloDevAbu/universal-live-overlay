/**
 * Shapes the screens work with before the native side provides them.
 *
 * These are frontend drafts. When the Rust types exist (settings in Phase 3,
 * overlays in Phase 4, layouts in Phase 8) each one is replaced by its
 * generated binding in ./bindings, and this file shrinks until it is gone.
 */
import type { OverlayInfo } from "./bindings/OverlayInfo";
import type { RefreshRate } from "./bindings/RefreshRate";

export type { RefreshRate };

export type SourceKind = "window" | "region" | "monitor";

export type OverlayState = "live" | "frozen" | "hidden" | "sourceLost";

export interface Overlay {
  id: string;
  name: string;
  sourceKind: SourceKind;
  /** Shown in the UI only. Never logged: it can be a window title. */
  sourceLabel: string;
  state: OverlayState;
  /** Percent, 10 to 100. */
  opacity: number;
  clickThrough: boolean;
  alwaysOnTop: boolean;
  refreshRate: RefreshRate;
}

/**
 * The draft shape of an overlay the engine reports, so the screens built in
 * Phase 2 show real overlays already. Phase 6 makes the screens use
 * `OverlayInfo` directly and removes this.
 */
export function overlayFromInfo(info: OverlayInfo): Overlay {
  const { config } = info;
  const isRegion = config.source.target.kind === "monitor" && config.crop !== null;
  return {
    id: String(info.id),
    name: config.name,
    sourceKind: isRegion ? "region" : config.source.target.kind,
    sourceLabel: config.source.label,
    // "created" lasts only while an overlay is being set up, and a closed
    // overlay is never reported, so the drafts' four states cover the rest.
    state: info.state === "created" || info.state === "closed" ? "live" : info.state,
    opacity: config.opacityPercent,
    clickThrough: config.clickThrough,
    alwaysOnTop: config.alwaysOnTop,
    refreshRate: config.refreshRate,
  };
}

export interface Layout {
  id: string;
  name: string;
  overlayCount: number;
  /** ISO 8601 time of the last save. */
  updatedAt: string;
}

export type Theme = "system" | "light" | "dark";

export interface Settings {
  theme: Theme;
  defaultRefreshRate: RefreshRate;
  /** Percent of the source resolution that is captured, 25 to 100. */
  captureScale: number;
  excludeOverlaysFromCapture: boolean;
  launchAtStartup: boolean;
  restoreLastLayout: boolean;
  closeToTray: boolean;
  checkForUpdates: boolean;
}

export const DEFAULT_SETTINGS: Settings = {
  theme: "system",
  defaultRefreshRate: "fps30",
  captureScale: 100,
  excludeOverlaysFromCapture: false,
  launchAtStartup: false,
  restoreLastLayout: false,
  closeToTray: true,
  checkForUpdates: true,
};

export const REFRESH_RATE_LABELS: Record<RefreshRate, string> = {
  fps15: "15 FPS",
  fps30: "30 FPS",
  fps60: "60 FPS",
};
