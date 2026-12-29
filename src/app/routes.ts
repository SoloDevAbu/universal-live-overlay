import {
  Bot,
  Crosshair,
  House,
  Keyboard,
  KeyRound,
  Layers,
  LayoutGrid,
  type LucideIcon,
  Settings,
} from "lucide-react";

export interface AppRoute {
  path: string;
  /** Name in the sidebar and in the window title. */
  label: string;
  icon: LucideIcon;
}

/** The main screens, in sidebar order. Ctrl / Cmd + 1 to 7 opens them in this order. */
export const APP_ROUTES: readonly AppRoute[] = [
  { path: "/", label: "Home", icon: House },
  { path: "/capture", label: "New capture", icon: Crosshair },
  { path: "/overlays", label: "Overlays", icon: Layers },
  { path: "/layouts", label: "Saved layouts", icon: LayoutGrid },
  { path: "/shortcuts", label: "Keyboard shortcuts", icon: Keyboard },
  { path: "/agents", label: "AI agents", icon: Bot },
  { path: "/settings", label: "Settings", icon: Settings },
];

/** Reached from the foot of the sidebar and from wherever Pro is mentioned. */
export const LICENSE_ROUTE: AppRoute = { path: "/license", label: "License", icon: KeyRound };

export const SCREENS: readonly AppRoute[] = [...APP_ROUTES, LICENSE_ROUTE];

/** Whether the native side may ask for the screen at `path`. */
export function isScreen(path: string): boolean {
  return SCREENS.some((route) => route.path === path);
}

export const APP_NAME = "Universal Live Overlay";
