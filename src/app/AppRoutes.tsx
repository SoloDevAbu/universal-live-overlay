import { Navigate, Route, Routes } from "react-router";
import { CaptureScreen } from "@/features/capture/CaptureScreen";
import { HomeScreen } from "@/features/home/HomeScreen";
import { LayoutsScreen } from "@/features/layouts/LayoutsScreen";
import { LicenseScreen } from "@/features/license/LicenseScreen";
import { ProScreen } from "@/features/license/ProScreen";
import { OverlaysScreen } from "@/features/overlays/OverlaysScreen";
import { SettingsScreen } from "@/features/settings/SettingsScreen";
import { ShortcutsScreen } from "@/features/shortcuts/ShortcutsScreen";
import { AppShell } from "./AppShell";

export function AppRoutes() {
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
        <Route path="settings" element={<SettingsScreen />} />
        <Route path="license" element={<LicenseScreen />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  );
}
