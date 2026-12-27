import { type ReactNode, useEffect } from "react";
import { Toaster, TooltipProvider } from "@/components/ui";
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
    return onIpcEvent("overlays:changed", (overlays) =>
      useOverlaysStore.getState().replaceAll(overlays.map(overlayFromInfo)),
    );
  }, []);

  return (
    <TooltipProvider>
      {children}
      <Toaster />
    </TooltipProvider>
  );
}
