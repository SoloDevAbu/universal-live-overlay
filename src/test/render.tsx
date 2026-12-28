import { mockIPC } from "@tauri-apps/api/mocks";
import { render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { MemoryRouter } from "react-router";
import { AppProviders } from "@/app/AppProviders";
import { AppRoutes } from "@/app/AppRoutes";
import { type FakeBackend, type FakeBackendOptions, installFakeBackend } from "@/dev/fakeBackend";
import type { AppInfo, OverlayInfo } from "@/ipc/commands";
import type { Layout } from "@/ipc/models";

export const APP_INFO: AppInfo = {
  version: "0.1.0",
  platform: "windows",
  arch: "x86_64",
  captureSupported: true,
  schemaVersion: 1,
};

/** Answers `app_info` and fails every other command, as the real app would for an unknown one. */
export function mockAppInfo(info: AppInfo = APP_INFO): void {
  mockIPC(
    (command) => {
      if (command === "app_info") return info;
      throw new Error(`unexpected command: ${command}`);
    },
    { shouldMockEvents: true },
  );
}

/**
 * Answers every command the way the native side does, from memory. Returns
 * the stand-in, to look at what was called and to play failures.
 */
export function mockBackend(options: FakeBackendOptions = {}): FakeBackend {
  return installFakeBackend(options);
}

/** Renders the whole app (providers, shell and screens) at `path`. */
export function renderApp(path = "/") {
  const user = userEvent.setup();
  const view = render(
    <AppProviders>
      <MemoryRouter initialEntries={[path]}>
        <AppRoutes />
      </MemoryRouter>
    </AppProviders>,
  );
  return { user, ...view };
}

/** Renders one component with the providers components rely on. */
export function renderUi(ui: ReactElement) {
  const user = userEvent.setup();
  const view = render(
    <AppProviders>
      <MemoryRouter>{ui}</MemoryRouter>
    </AppProviders>,
  );
  return { user, ...view };
}

/** An overlay in the shape the engine reports it, for events and commands. */
export function makeOverlayInfo(
  name = "Tutorial video",
  id = 1,
  target: OverlayInfo["config"]["source"]["target"] = { kind: "window", id: 101 },
): OverlayInfo {
  return {
    id,
    config: {
      name,
      source: {
        target,
        label: target.kind === "window" ? "Browser" : "Display 2",
        appName: target.kind === "window" ? "Browser" : "",
        stableKey: "",
      },
      crop: null,
      frame: { x: 48, y: 48, width: 480, height: 270 },
      opacityPercent: 100,
      clickThrough: false,
      alwaysOnTop: true,
      refreshRate: "fps30",
      showCursor: true,
      excludeFromCapture: false,
      visible: true,
      style: {
        cornerRadius: 0,
        borderWidth: 0,
        borderColor: { r: 255, g: 255, b: 255, a: 255 },
        shadow: false,
        background: { r: 0, g: 0, b: 0, a: 255 },
      },
      view: { fit: "contain", zoomPercent: 100, panX: 0, panY: 0 },
      aspectLocked: false,
      snap: true,
      showControls: true,
      sensitive: false,
    },
    state: "live",
    frozen: false,
    interactive: false,
    inputRefused: null,
    sourceSize: { width: 1280, height: 720 },
    lostReason: null,
    hiddenByPrivacyMode: false,
    preview: false,
  };
}

export function makeLayout(patch: Partial<Layout> = {}): Layout {
  return {
    id: "layout-1",
    name: "Coding",
    overlayCount: 2,
    updatedAt: "2026-12-20T09:30:00Z",
    ...patch,
  };
}
