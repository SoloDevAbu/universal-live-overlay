import { AppWindow, type LucideIcon, Monitor, SquareDashed } from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui";
import type { OverlayConfig } from "@/ipc/bindings/OverlayConfig";
import type { OverlayState } from "@/ipc/bindings/OverlayState";
import type { RefreshRate } from "@/ipc/bindings/RefreshRate";
import type { SessionEndReason } from "@/ipc/bindings/SessionEndReason";
import type { OverlayInfo } from "@/ipc/commands";

/** What the user chose to capture. A screen region is a monitor with a crop. */
export type SourceKind = "window" | "region" | "monitor";

type SourceAndCrop = Pick<OverlayConfig, "source" | "crop">;

export function sourceKindOf(config: SourceAndCrop): SourceKind {
  if (config.source.target.kind === "window") return "window";
  return config.crop === null ? "monitor" : "region";
}

export const SOURCE_KIND_ICONS: Record<SourceKind, LucideIcon> = {
  window: AppWindow,
  region: SquareDashed,
  monitor: Monitor,
};

export const SOURCE_KIND_LABELS: Record<SourceKind, string> = {
  window: "Window",
  region: "Screen region",
  monitor: "Monitor",
};

export const REFRESH_RATE_OPTIONS: ReadonlyArray<{ value: RefreshRate; label: string }> = [
  { value: "fps15", label: "15 FPS" },
  { value: "fps30", label: "30 FPS" },
  { value: "fps60", label: "60 FPS" },
];

/** "Window: Project notes (Text editor)", "Screen region: Display 2, 960 × 320". */
export function sourceText(config: SourceAndCrop): string {
  const { label, appName } = config.source;
  const name = appName && appName !== label ? `${label} (${appName})` : label;
  return config.crop ? `${name}, ${config.crop.width} × ${config.crop.height}` : name;
}

// "created" lasts only while an overlay is being set up and "closed" is never
// listed; both read as live if they are ever seen.
const STATE_LABELS: Record<OverlayState, string> = {
  created: "Live",
  live: "Live",
  frozen: "Frozen",
  hidden: "Hidden",
  sourceLost: "Source lost",
  closed: "Closed",
};

const STATE_TONES: Record<OverlayState, BadgeTone> = {
  created: "success",
  live: "success",
  frozen: "accent",
  hidden: "neutral",
  sourceLost: "danger",
  closed: "neutral",
};

export function OverlayStateBadge({ state }: { state: OverlayState }) {
  return <Badge tone={STATE_TONES[state]}>{STATE_LABELS[state]}</Badge>;
}

const LOST_TEXT: Record<SessionEndReason, string> = {
  sourceClosed: "The window was closed or the display was disconnected.",
  stoppedBySystem: "The system stopped the capture.",
  deviceLost: "The graphics device was reset and the capture could not be restarted.",
  failed: "The capture stopped because of an error.",
  notRestored: "Its window or display is not there, or it is not certain which one it is.",
};

/** Why an overlay has no source any more, in a sentence. */
export function lostReasonText(overlay: OverlayInfo): string {
  return overlay.lostReason ? LOST_TEXT[overlay.lostReason] : LOST_TEXT.failed;
}

/**
 * Whether the app reconnects the overlay by itself once its source is back.
 * It does not where it could pick the wrong one, where a frozen picture
 * would be lost, and where the capture was stopped on purpose.
 */
export function reconnectsItself(overlay: OverlayInfo): boolean {
  return (
    overlay.state === "sourceLost" &&
    overlay.lostReason !== "stoppedBySystem" &&
    !overlay.frozen &&
    !overlay.config.source.ambiguous
  );
}

/**
 * On Windows an overlay inside its own source would repeat itself, so the
 * engine keeps every overlay out of all captures while a monitor is captured.
 */
export const WINDOWS_EXCLUSION_NOTE =
  "While any overlay shows a whole monitor or a screen region, every overlay is hidden from screen sharing, whatever is set here.";
