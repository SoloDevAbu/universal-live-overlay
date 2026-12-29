import { Navigate, Route, Routes } from "react-router";
import { AgentsScreen } from "@/features/agents/AgentsScreen";
import { CaptureScreen } from "@/features/capture/CaptureScreen";
import { HomeScreen } from "@/features/home/HomeScreen";
import { LayoutsScreen } from "@/features/layouts/LayoutsScreen";
import { LicenseScreen } from "@/features/license/LicenseScreen";
import { ProScreen } from "@/features/license/ProScreen";
import { Introduction } from "@/features/onboarding/Introduction";
import { OverlaysScreen } from "@/features/overlays/OverlaysScreen";
import { SettingsScreen } from "@/features/settings/SettingsScreen";
import { ShortcutsScreen } from "@/features/shortcuts/ShortcutsScreen";
import { useOnboardingStore } from "@/stores/onboarding";
import { AppShell } from "./AppShell";

export function AppRoutes() {
  const introduction = useOnboardingStore((store) => store.state);
  // Only at the very first start, for the moment until the native side has
  // answered: neither the app nor the introduction should flash by.
  if (introduction === "unknown") return null;
  if (introduction === "needed") return <Introduction />;
  return (
    <Routes>
      <Route element={<AppShell />}>
        <Route index element={<HomeScreen />} />
        <Route path="capture" element={<CaptureScreen />} />
        <Route path="overlays" element={<OverlaysScreen />} />
        <Route
          path="layouts"
          element={
            <ProScreen
              feature="savedLayouts"
              title="Saved layouts"
              description="Save a set of overlays with their places and settings, and bring it back in one click. Layouts you saved earlier are kept."
            >
              <LayoutsScreen />
            </ProScreen>
          }
        />
        <Route path="shortcuts" element={<ShortcutsScreen />} />
        <Route
          path="agents"
          element={
            <ProScreen
              feature="agentControl"
              title="AI agents"
              description="Let an AI agent on this computer set up overlays for you. The app keeps it within limits, and asks you before anything that matters."
            >
              <AgentsScreen />
            </ProScreen>
          }
        />
        <Route path="settings" element={<SettingsScreen />} />
        <Route path="license" element={<LicenseScreen />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  );
}
