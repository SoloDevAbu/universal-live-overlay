import { mockIPC } from "@tauri-apps/api/mocks";
import { render } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { MemoryRouter } from "react-router";
import { AppProviders } from "@/app/AppProviders";
import { AppRoutes } from "@/app/AppRoutes";
import {
  type FakeBackend,
  type FakeBackendOptions,
  type FakeLayout,
  installFakeBackend,
} from "@/dev/fakeBackend";
import type { AppInfo, LayoutInfo, OverlayInfo } from "@/ipc/commands";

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
        stableKey: target.kind === "window" ? "browser" : `display-${target.id}`,
        ambiguous: false,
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
    looksForSource: false,
    hiddenByPrivacyMode: false,
    preview: false,
  };
}

export function makeLayout(patch: Partial<LayoutInfo> = {}): LayoutInfo {
  return {
    id: 1,
    name: "Coding",
    overlayCount: 2,
    createdAt: 1_797_758_200,
    updatedAt: 1_797_758_200,
    lastUsedAt: 1_797_758_200,
    ...patch,
  };
}

/** A saved layout for the stand-in, holding these overlays as they are. */
export function makeSavedLayout(
  patch: Partial<LayoutInfo>,
  overlays: OverlayInfo[] = [makeOverlayInfo()],
): FakeLayout {
  const info = makeLayout({ ...patch, overlayCount: overlays.length });
  return {
    info,
    items: overlays.map(({ config }, index) => ({
      id: info.id * 100 + index,
      config,
      shortcut: null,
    })),
  };
}
