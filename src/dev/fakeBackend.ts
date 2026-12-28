/**
 * A stand-in for the native side, for tests and for working on the screens in
 * a browser ("?demo"). It answers every command from memory, keeps the same
 * books the engine keeps (overlays, their states, the event after each
 * change) and can be told to fail. It is never part of a release build.
 */
import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type { Feature } from "@/ipc/bindings/Feature";
import type { ShortcutInfo } from "@/ipc/bindings/ShortcutInfo";
import type { Tier } from "@/ipc/bindings/Tier";
import type {
  AppInfo,
  CaptureStatus,
  CommandError,
  CreateOverlay,
  LicenseStatus,
  OverlayInfo,
  OverlayPatch,
  PermissionState,
  Settings,
  SettingsPatch,
  SourceList,
  StorageStatus,
} from "@/ipc/commands";
import { DEFAULT_SETTINGS } from "@/stores/settings";

export const SAMPLE_SOURCES: SourceList = {
  monitors: [
    {
      id: 1,
      name: "Display 1",
      stableKey: "display-1",
      bounds: { x: 0, y: 0, width: 2560, height: 1440 },
      scalePercent: 100,
      primary: true,
    },
    {
      id: 2,
      name: "Display 2",
      stableKey: "display-2",
      bounds: { x: 2560, y: 0, width: 1920, height: 1080 },
      scalePercent: 100,
      primary: false,
    },
  ],
  windows: [
    {
      id: 101,
      title: "Project notes",
      appName: "Text editor",
      appKey: "editor",
      bounds: { x: 100, y: 100, width: 1280, height: 800 },
      minimized: false,
    },
    {
      id: 102,
      title: "Quarterly report.pdf",
      appName: "PDF reader",
      appKey: "pdf",
      bounds: { x: 300, y: 200, width: 1000, height: 700 },
      minimized: true,
    },
    {
      id: 103,
      title: "Terminal",
      appName: "Terminal",
      appKey: "terminal",
      bounds: { x: 500, y: 300, width: 900, height: 600 },
      minimized: false,
    },
  ],
};

export interface FakeBackendOptions {
  appInfo?: Partial<AppInfo>;
  settings?: Partial<Settings>;
  sources?: SourceList;
  capture?: Partial<CaptureStatus["capabilities"]>;
  permission?: PermissionState;
  /** What the permission becomes when the app asks for it. */
  permissionAfterRequest?: PermissionState;
  /** Whether the app may send input to other applications. */
  inputPermission?: PermissionState;
  /** What that becomes when the app asks for it. */
  inputPermissionAfterRequest?: PermissionState;
  storage?: StorageStatus;
  overlays?: OverlayInfo[];
  /** Pro unless told otherwise. */
  tier?: Tier;
  /** Other parts of the license answer, such as a free version with other limits. */
  license?: Partial<LicenseStatus>;
}

export interface FakeBackend {
  /** Every command received, oldest first. */
  calls: Array<{ command: string; args: Record<string, unknown> }>;
  /** The arguments of each call of one command. */
  callsOf: (command: string) => Array<Record<string, unknown>>;
  overlays: () => OverlayInfo[];
  settings: () => Settings;
  /** Makes the next call of `command` fail with this error. */
  failNext: (command: string, error: CommandError) => void;
  /** Makes every call of `command` wait until the returned function is called. */
  hold: (command: string) => () => void;
  setSources: (sources: SourceList) => void;
  setPermission: (permission: PermissionState) => void;
  setInputPermission: (permission: PermissionState) => void;
  /** Plays what became of the last click on an interactive overlay. */
  reportInput: (overlayId: number, refused: OverlayInfo["inputRefused"]) => Promise<void>;
  /** Plays the system closing a source: its overlays lose it, and an event follows. */
  loseSource: (overlayId: number) => Promise<void>;
  /** Where the main window's content area is, in desktop pixels. */
  window: { x: number; y: number; scale: number };
}

/** The one license key the stand-in accepts. */
export const SAMPLE_LICENSE_KEY = "ULO1-SAMPLE00-KEY00000";

const ALL_FEATURES: Feature[] = [
  "monitorCapture",
  "savedLayouts",
  "layoutRestore",
  "customization",
  "magnification",
  "customShortcuts",
  "performanceControls",
  "snapping",
  "interactiveMode",
];

/** What `ulo_core::plan` answers for each tier. */
export function licenseStatus(tier: Tier): LicenseStatus {
  const pro = tier === "pro";
  return {
    tier,
    capabilities: { maxOverlays: pro ? null : 1, features: pro ? ALL_FEATURES : [] },
    license: pro ? { number: "0123-4567-89AB-CDEF", devices: 2, issuedAt: 1_798_000_000 } : null,
    storedKeyRejected: false,
    devicesPerLicense: 2,
  };
}

/** The built-in shortcuts, as `ulo_core::shortcuts` defines them. */
const SHORTCUT_DEFAULTS: Record<string, string | null> = {
  emergency: "Ctrl+Alt+Shift+Backspace",
  toggleAll: "Ctrl+Alt+Shift+H",
  newCapture: "Ctrl+Alt+Shift+N",
  toggleClickThrough: "Ctrl+Alt+Shift+T",
  toggleFreeze: "Ctrl+Alt+Shift+F",
};

function fail(code: CommandError["code"], message: string): never {
  throw { code, message } satisfies CommandError;
}

function stateOf(overlay: OverlayInfo): OverlayInfo["state"] {
  if (overlay.lostReason !== null) return "sourceLost";
  if (!overlay.config.visible || overlay.hiddenByPrivacyMode) return "hidden";
  return overlay.frozen ? "frozen" : "live";
}

/** Installs the stand-in. Call `clearMocks` (tests do, after each) to remove it. */
export function installFakeBackend(options: FakeBackendOptions = {}): FakeBackend {
  const appInfo: AppInfo = {
    version: "0.1.0",
    platform: "windows",
    arch: "x86_64",
    captureSupported: true,
    schemaVersion: 5,
    ...options.appInfo,
  };
  let settings: Settings = { ...DEFAULT_SETTINGS, ...options.settings };
  let sources = options.sources ?? SAMPLE_SOURCES;
  let permission = options.permission ?? "granted";
  let inputPermission = options.inputPermission ?? "granted";
  let storage: StorageStatus = options.storage ?? { health: "ok", persistent: true };
  let overlays = options.overlays ?? [];
  let nextId = overlays.reduce((max, overlay) => Math.max(max, overlay.id), 0) + 1;
  let privacyMode = false;
  let license: LicenseStatus = { ...licenseStatus(options.tier ?? "pro"), ...options.license };
  const failures = new Map<string, CommandError[]>();
  let shortcuts: Record<string, string | null> = { ...SHORTCUT_DEFAULTS };
  const holds = new Map<string, Promise<void>>();
  const windowGeometry = { x: 200, y: 100, scale: 1 };

  const capabilities: CaptureStatus["capabilities"] = {
    captureSupported: appInfo.captureSupported,
    canHideCursor: true,
    canExcludeFromCapture: true,
    needsPermission: appInfo.platform === "macos",
    canForwardInput: true,
    inputNeedsPermission: appInfo.platform === "macos",
    ...options.capture,
  };

  async function changed() {
    await emit("overlays:changed", overlays);
  }

  function describe(target: CreateOverlay["target"]) {
    if (target.kind === "monitor") {
      const monitor = sources.monitors.find((candidate) => candidate.id === target.id);
      if (!monitor) fail("sourceUnavailable", "This window or monitor is no longer available.");
      return {
        label: monitor.name,
        appName: "",
        stableKey: monitor.stableKey,
        size: { width: monitor.bounds.width, height: monitor.bounds.height },
      };
    }
    const found = sources.windows.find((candidate) => candidate.id === target.id);
    if (!found) fail("sourceUnavailable", "This window or monitor is no longer available.");
    return {
      label: found.title,
      appName: found.appName,
      stableKey: found.appKey,
      size: { width: found.bounds.width, height: found.bounds.height },
    };
  }

  function find(id: unknown): OverlayInfo {
    const overlay = overlays.find((candidate) => candidate.id === id);
    if (!overlay) fail("notFound", "This overlay no longer exists.");
    return overlay;
  }

  /** Brings an overlay's state in line with privacy mode, like the engine does. */
  function settled(overlay: OverlayInfo): OverlayInfo {
    const next = {
      ...overlay,
      hiddenByPrivacyMode: privacyMode && overlay.config.sensitive && overlay.config.visible,
    };
    return { ...next, state: stateOf(next) };
  }

  function requireFeature(feature: Feature, message: string) {
    if (!license.capabilities.features.includes(feature)) fail("needsPro", message);
  }

  function create(request: CreateOverlay): OverlayInfo {
    const { maxOverlays } = license.capabilities;
    if (!request.preview) {
      const count = overlays.filter((overlay) => !overlay.preview).length;
      if (maxOverlays !== null && count >= maxOverlays) {
        fail("needsPro", "The free version has one overlay at a time. Pro has no limit.");
      }
      if (request.target.kind === "monitor" && !request.crop) {
        requireFeature("monitorCapture", "Showing a whole monitor is part of Pro.");
      }
    }
    if (permission === "denied") {
      fail("permissionDenied", "The app is not allowed to capture the screen.");
    }
    const source = describe(request.target);
    const overlay: OverlayInfo = {
      id: nextId++,
      config: {
        name: (request.name ?? source.label).trim(),
        source: {
          target: request.target,
          label: source.label,
          appName: source.appName,
          stableKey: source.stableKey,
        },
        crop: request.crop ?? null,
        frame: request.frame ?? { x: 48, y: 48, width: 480, height: 270 },
        opacityPercent: request.opacityPercent ?? settings.defaultOpacityPercent,
        clickThrough: request.clickThrough ?? false,
        alwaysOnTop: request.alwaysOnTop ?? true,
        refreshRate: request.refreshRate ?? settings.defaultRefreshRate,
        showCursor: request.showCursor ?? true,
        excludeFromCapture: request.excludeFromCapture ?? settings.excludeOverlaysFromCapture,
        visible: request.visible ?? true,
        style: request.style ?? {
          cornerRadius: 0,
          borderWidth: 0,
          borderColor: { r: 255, g: 255, b: 255, a: 255 },
          shadow: false,
          background: { r: 0, g: 0, b: 0, a: 255 },
        },
        view: request.view ?? { fit: "contain", zoomPercent: 100, panX: 0, panY: 0 },
        aspectLocked: request.aspectLocked ?? false,
        snap: request.snap ?? true,
        showControls: request.showControls ?? true,
        sensitive: request.sensitive ?? false,
      },
      state: "live",
      frozen: false,
      interactive: false,
      inputRefused: null,
      sourceSize: source.size,
      lostReason: null,
      hiddenByPrivacyMode: false,
      preview: request.preview ?? false,
    };
    const created = settled(overlay);
    overlays = [...overlays, created];
    return created;
  }

  function update(id: unknown, patch: OverlayPatch): OverlayInfo {
    const current = find(id);
    const { target, frozen, interactive, ...config } = patch;
    const next: OverlayInfo = { ...current, config: { ...current.config, ...config } };
    if (target) {
      const source = describe(target);
      next.config.source = {
        target,
        label: source.label,
        appName: source.appName,
        stableKey: source.stableKey,
      };
      next.sourceSize = source.size;
      next.lostReason = null;
      if (patch.crop === undefined) next.config.crop = null;
    }
    if (frozen !== undefined) next.frozen = frozen;
    if (interactive && !current.interactive) {
      requireFeature("interactiveMode", "Interactive mode is part of Pro.");
      if (config.clickThrough || next.sourceSize === null) {
        fail("invalidInput", "This overlay cannot be interactive.");
      }
      if (inputPermission === "denied") {
        fail("inputPermissionDenied", "The app is not allowed to send input to other apps.");
      }
      next.interactive = true;
      next.config.clickThrough = false;
    } else if (interactive === false || config.clickThrough || (target && !interactive)) {
      next.interactive = false;
      next.inputRefused = null;
    }
    const updated = settled(next);
    overlays = overlays.map((overlay) => (overlay.id === id ? updated : overlay));
    return updated;
  }

  function shortcutList(): ShortcutInfo[] {
    return Object.entries(shortcuts).map(([action, accelerator]) => ({
      action,
      accelerator,
      defaultAccelerator: SHORTCUT_DEFAULTS[action] ?? null,
      status: accelerator === null ? "off" : "active",
    }));
  }

  async function shortcutsChanged(): Promise<ShortcutInfo[]> {
    const list = shortcutList();
    await emit("shortcuts:changed", list);
    return list;
  }

  async function answer(command: string, args: Record<string, unknown>): Promise<unknown> {
    switch (command) {
      case "app_info":
        return appInfo;
      case "storage_status":
        return storage;
      case "storage_acknowledge_recovery":
        storage = { ...storage, health: "ok" };
        return storage;
      case "settings_get":
        return settings;
      case "settings_update": {
        const patch = args.patch as SettingsPatch;
        const scale = patch.resolutionScalePercent;
        if (scale !== undefined && (scale < 25 || scale > 100)) {
          fail("invalidInput", "resolutionScalePercent must be between 25 and 100.");
        }
        settings = { ...settings, ...patch };
        return settings;
      }
      case "settings_reset":
        settings = DEFAULT_SETTINGS;
        return settings;
      case "capture_status":
        return { capabilities, permission, inputPermission } satisfies CaptureStatus;
      case "capture_request_permission":
        permission = options.permissionAfterRequest ?? permission;
        return permission;
      case "input_request_permission":
        inputPermission = options.inputPermissionAfterRequest ?? inputPermission;
        return inputPermission;
      case "sources_list":
        if (!capabilities.captureSupported) {
          fail("unsupported", "Screen capture is not available on this system.");
        }
        if (permission === "denied") {
          fail("permissionDenied", "The app is not allowed to capture the screen.");
        }
        return sources;
      case "overlay_list":
        return overlays;
      case "overlay_create": {
        const overlay = create(args.request as CreateOverlay);
        await changed();
        return overlay;
      }
      case "overlay_update": {
        const overlay = update(args.id, args.patch as OverlayPatch);
        await changed();
        return overlay;
      }
      case "overlay_close":
        find(args.id);
        overlays = overlays.filter((overlay) => overlay.id !== args.id);
        await changed();
        return undefined;
      case "overlays_bring_on_screen":
        // Every overlay of the stand-in is on its one screen.
        return false;
      case "privacy_mode_get":
        return privacyMode;
      case "privacy_mode_set":
        if (privacyMode !== args.on) {
          privacyMode = args.on === true;
          overlays = overlays.map(settled);
          await changed();
        }
        return privacyMode;
      case "license_status":
        return license;
      case "license_activate":
        if (String(args.key).trim() !== SAMPLE_LICENSE_KEY) {
          fail("licenseInvalid", "This license key is not valid. Check that you copied all of it.");
        }
        license = licenseStatus("pro");
        return license;
      case "license_remove":
        license = licenseStatus("free");
        return license;
      case "shortcuts_list":
        return shortcutList();
      case "shortcut_set": {
        const action = String(args.action);
        const accelerator = (args.accelerator as string | null) ?? null;
        if (action !== "emergency" && accelerator !== null) {
          requireFeature("customShortcuts", "Choosing your own shortcuts is part of Pro.");
        }
        const holder = Object.keys(shortcuts).find(
          (other) => other !== action && accelerator !== null && shortcuts[other] === accelerator,
        );
        if (holder && (!args.takeOver || holder === "emergency")) {
          fail("shortcutTaken", "Another action already uses this shortcut.");
        }
        if (holder) shortcuts[holder] = null;
        shortcuts[action] = accelerator;
        return shortcutsChanged();
      }
      case "shortcut_reset":
        shortcuts[String(args.action)] = SHORTCUT_DEFAULTS[String(args.action)] ?? null;
        return shortcutsChanged();
      case "shortcuts_reset_all":
        shortcuts = { ...SHORTCUT_DEFAULTS };
        return shortcutsChanged();
      case "shortcuts_set_recording":
        return undefined;
      case "overlays_emergency_recover":
        overlays = overlays
          .filter((overlay) => !overlay.preview)
          .map((overlay) => {
            return settled({
              ...overlay,
              interactive: false,
              inputRefused: null,
              config: { ...overlay.config, clickThrough: false, visible: false },
            });
          });
        await changed();
        return undefined;
      // The window calls the capture preview makes to find its place on screen.
      case "plugin:window|inner_position":
        return { x: windowGeometry.x, y: windowGeometry.y };
      case "plugin:window|scale_factor":
        return windowGeometry.scale;
      case "plugin:window|is_focused":
        return true;
      default:
        throw new Error(`unexpected command: ${command}`);
    }
  }

  const backend: FakeBackend = {
    calls: [],
    callsOf: (command) =>
      backend.calls.filter((call) => call.command === command).map((call) => call.args),
    overlays: () => overlays,
    settings: () => settings,
    failNext: (command, error) => {
      failures.set(command, [...(failures.get(command) ?? []), error]);
    },
    hold: (command) => {
      let release: () => void = () => {};
      holds.set(
        command,
        new Promise<void>((resolve) => {
          release = resolve;
        }),
      );
      return () => {
        holds.delete(command);
        release();
      };
    },
    setSources: (next) => {
      sources = next;
    },
    setPermission: (next) => {
      permission = next;
    },
    setInputPermission: (next) => {
      inputPermission = next;
    },
    reportInput: async (overlayId, refused) => {
      overlays = overlays.map((overlay) =>
        overlay.id === overlayId && overlay.interactive
          ? { ...overlay, inputRefused: refused }
          : overlay,
      );
      await changed();
    },
    loseSource: async (overlayId) => {
      overlays = overlays.map((overlay) =>
        overlay.id === overlayId
          ? {
              ...overlay,
              state: "sourceLost",
              lostReason: "sourceClosed",
              sourceSize: null,
              interactive: false,
              inputRefused: null,
            }
          : overlay,
      );
      await changed();
    },
    window: windowGeometry,
  };

  mockWindows("main");
  mockIPC(
    async (command, payload) => {
      const args = (payload ?? {}) as Record<string, unknown>;
      if (!command.startsWith("plugin:")) backend.calls.push({ command, args });
      await holds.get(command);
      const failure = failures.get(command)?.shift();
      if (failure) throw failure;
      return answer(command, args);
    },
    { shouldMockEvents: true },
  );

  return backend;
}
