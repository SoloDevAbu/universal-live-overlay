import { type ReactNode, useEffect } from "react";
import { Toaster, TooltipProvider } from "@/components/ui";
import { ConsentDialog } from "@/features/agents/ConsentDialog";
import { closeLeftoverPreview } from "@/features/capture/useNativePreview";
import { listOverlays, type OverlayInfo } from "@/ipc/commands";
import { onIpcEvent } from "@/ipc/events";
import { applyTheme } from "@/lib/theme";
import { useAgentsStore } from "@/stores/agents";
import { useAppInfoStore } from "@/stores/appInfo";
import { useLayoutsStore } from "@/stores/layouts";
import { useLicenseStore } from "@/stores/license";
import { useOnboardingStore } from "@/stores/onboarding";
import { useOverlaysStore } from "@/stores/overlays";
import { useSettingsStore } from "@/stores/settings";
import { useStorageStore } from "@/stores/storage";
import { useUpdatesStore } from "@/stores/updates";

/**
 * Everything the screens rely on that lives outside the router: tooltips,
 * toasts, the appearance choice, the app details and the subscriptions that
 * keep stores in step with the native side.
 */
export function AppProviders({ children }: { children: ReactNode }) {
  const appearance = useSettingsStore((store) => store.settings.appearance);

  useEffect(() => {
    applyTheme(appearance);
  }, [appearance]);

  useEffect(() => {
    void useAppInfoStore.getState().load();
    void useSettingsStore.getState().load();
    void useStorageStore.getState().load();
    void useLicenseStore.getState().load();
    void useOnboardingStore.getState().load();
    closeLeftoverPreview();
    const stopFollowingLayouts = useLayoutsStore.getState().follow();
    const stopFollowingAgents = useAgentsStore.getState().follow();
    const stopFollowingUpdates = useUpdatesStore.getState().follow();

    // The event only reports changes, so overlays that exist before this
    // window listens (a reload, a window opened later) are asked for once.
    // An event that arrives first is newer than the answer and wins.
    let current = true;
    let heardEvent = false;
    const show = (overlays: OverlayInfo[]) => useOverlaysStore.getState().replaceAll(overlays);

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
      stopFollowingLayouts();
      stopFollowingAgents();
      stopFollowingUpdates();
    };
  }, []);

  return (
    <TooltipProvider>
      {children}
      <ConsentDialog />
      <Toaster />
    </TooltipProvider>
  );
}
