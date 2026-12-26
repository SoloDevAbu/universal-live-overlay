import { Navigate, Route, Routes } from "react-router";
import { CaptureScreen } from "@/features/capture/CaptureScreen";
import { HomeScreen } from "@/features/home/HomeScreen";
import { LayoutsScreen } from "@/features/layouts/LayoutsScreen";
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
        <Route path="layouts" element={<LayoutsScreen />} />
        <Route path="shortcuts" element={<ShortcutsScreen />} />
        <Route path="settings" element={<SettingsScreen />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  );
}
