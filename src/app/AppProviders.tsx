import { type ReactNode, useEffect } from "react";
import { Toaster, TooltipProvider } from "@/components/ui";
import type { OverlayInfo } from "@/ipc/bindings/OverlayInfo";
import { listOverlays } from "@/ipc/commands";
import { onIpcEvent } from "@/ipc/events";
import { overlayFromInfo } from "@/ipc/models";
import { applyTheme } from "@/lib/theme";
import { useAppInfoStore } from "@/stores/appInfo";
import { useOverlaysStore } from "@/stores/overlays";
import { useSettingsStore } from "@/stores/settings";

/**
 * Everything the screens rely on that lives outside the router: tooltips,
 * toasts, the appearance choice, the app details and the subscriptions that
 * keep stores in step with the native side.
 */
export function AppProviders({ children }: { children: ReactNode }) {
  const theme = useSettingsStore((store) => store.settings.theme);

  useEffect(() => {
    applyTheme(theme);
  }, [theme]);

  useEffect(() => {
    void useAppInfoStore.getState().load();

    // The event only reports changes, so overlays that exist before this
    // window listens (a reload, a window opened later) are asked for once.
    // An event that arrives first is newer than the answer and wins.
    let current = true;
    let heardEvent = false;
    const show = (overlays: OverlayInfo[]) =>
      useOverlaysStore.getState().replaceAll(overlays.map(overlayFromInfo));

    const stopListening = onIpcEvent("overlays:changed", (overlays) => {
      heardEvent = true;
      show(overlays);
    });
    listOverlays().then(
      (overlays) => {
        if (current && !heardEvent) show(overlays);
      },
      () => {
        // Outside the desktop app there is no engine to ask.
      },
    );

    return () => {
      current = false;
      stopListening();
    };
  }, []);

  return (
    <TooltipProvider>
      {children}
      <Toaster />
    </TooltipProvider>
  );
}
