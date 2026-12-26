import { AppWindow, type LucideIcon, Monitor, SquareDashed } from "lucide-react";
import { Badge, type BadgeTone } from "@/components/ui";
import type { OverlayState, SourceKind } from "@/ipc/models";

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

const STATE_LABELS: Record<OverlayState, string> = {
  live: "Live",
  frozen: "Frozen",
  hidden: "Hidden",
  sourceLost: "Source lost",
};

const STATE_TONES: Record<OverlayState, BadgeTone> = {
  live: "success",
  frozen: "accent",
  hidden: "neutral",
  sourceLost: "danger",
};

export function OverlayStateBadge({ state }: { state: OverlayState }) {
  return <Badge tone={STATE_TONES[state]}>{STATE_LABELS[state]}</Badge>;
}
