import { mockIPC } from "@tauri-apps/api/mocks";
import { describe, expect, it } from "vitest";
import type {
  CaptureStatus,
  CommandError,
  OverlayInfo,
  Settings,
  SourceList,
  StorageStatus,
} from "./commands";
import {
  acknowledgeStorageRecovery,
  bringOverlaysOnScreen,
  checkForUpdate,
  closeOverlay,
  createOverlay,
  downloadUpdate,
  finishOnboarding,
  getCaptureStatus,
  getPrivacyMode,
  getSettings,
  getStorageStatus,
  getUpdateStatus,
  installUpdate,
  isCommandError,
  isOnboardingNeeded,
  listOverlays,
  listSources,
  openLicenses,
  openLogs,
  openPermissionSettings,
  requestCapturePermission,
  requestInputPermission,
  resetSettings,
  restartApp,
  setPrivacyMode,
  updateOverlay,
  updateSettings,
  wereLayoutsLeftClosed,
} from "./commands";

const settings: Settings = {
  appearance: "system",
  defaultRefreshRate: "fps30",
  adaptiveRefresh: true,
  resolutionScalePercent: 100,
  defaultOpacityPercent: 100,
  snappingEnabled: true,
  snapDistancePx: 12,
  excludeOverlaysFromCapture: false,
  launchAtStartup: false,
  startMinimized: false,
  restoreLastLayout: false,
  closeToTray: true,
  checkForUpdates: true,
  agentControl: false,
};

describe("isCommandError", () => {
  it("accepts the error shape commands return", () => {
    expect(isCommandError({ code: "internal", message: "boom" })).toBe(true);
  });

  it("rejects everything else", () => {
    expect(isCommandError(null)).toBe(false);
    expect(isCommandError("boom")).toBe(false);
    expect(isCommandError(new Error("boom"))).toBe(false);
    expect(isCommandError({ code: 1, message: "boom" })).toBe(false);
  });
});

describe("settings commands", () => {
  it("reads the settings", async () => {
    mockIPC((command, args) => {
      expect(command).toBe("settings_get");
      expect(args).toEqual({});
      return settings;
    });
    await expect(getSettings()).resolves.toEqual(settings);
  });

  it("sends a partial change under the argument name the command expects", async () => {
    const calls: unknown[] = [];
    mockIPC((command, args) => {
      calls.push([command, args]);
      return { ...settings, appearance: "dark", snapDistancePx: 20 };
    });

    const next = await updateSettings({ appearance: "dark", snapDistancePx: 20 });

    expect(calls).toEqual([
      ["settings_update", { patch: { appearance: "dark", snapDistancePx: 20 } }],
    ]);
    expect(next.appearance).toBe("dark");
    expect(next.closeToTray).toBe(true);
  });

  it("passes a rejected value through as a command error", async () => {
    const rejection: CommandError = {
      code: "invalidInput",
      message: "snapDistancePx must be between 1 and 64",
    };
    mockIPC(() => {
      throw rejection;
    });

    const error = await updateSettings({ snapDistancePx: 0 }).catch((e: unknown) => e);

    expect(isCommandError(error)).toBe(true);
    expect(error).toEqual(rejection);
  });

  it("resets the settings", async () => {
    mockIPC((command) => {
      expect(command).toBe("settings_reset");
      return settings;
    });
    await expect(resetSettings()).resolves.toEqual(settings);
  });
});

describe("getStorageStatus", () => {
  it("reports how the database came up", async () => {
    const status: StorageStatus = { health: "recoveredFromCorruption", persistent: true };
    mockIPC((command) => {
      expect(command).toBe("storage_status");
      return status;
    });
    await expect(getStorageStatus()).resolves.toEqual(status);
  });

  it("confirms that the user saw the recovery notice", async () => {
    const status: StorageStatus = { health: "ok", persistent: true };
    mockIPC((command) => {
      expect(command).toBe("storage_acknowledge_recovery");
      return status;
    });
    await expect(acknowledgeStorageRecovery()).resolves.toEqual(status);
  });
});

const overlay: OverlayInfo = {
  id: 3,
  config: {
    name: "Overlay 3",
    source: {
      target: { kind: "window", id: 101 },
      label: "Sample video",
      appName: "Player",
      stableKey: "sample.player",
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

/** Records every call and answers with `result`. */
function recordCalls(result: unknown): unknown[] {
  const calls: unknown[] = [];
  mockIPC((command, args) => {
    calls.push([command, args]);
    return result;
  });
  return calls;
}

describe("capture commands", () => {
  it("reads what the system can capture", async () => {
    const status: CaptureStatus = {
      capabilities: {
        captureSupported: true,
        canHideCursor: true,
        canExcludeFromCapture: false,
        needsPermission: true,
        canForwardInput: true,
        inputNeedsPermission: true,
      },
      permission: "denied",
      inputPermission: "denied",
    };
    const calls = recordCalls(status);
    await expect(getCaptureStatus()).resolves.toEqual(status);
    expect(calls).toEqual([["capture_status", {}]]);
  });

  it("asks for the permission", async () => {
    const calls = recordCalls("granted");
    await expect(requestCapturePermission()).resolves.toBe("granted");
    expect(calls).toEqual([["capture_request_permission", {}]]);
  });

  it("asks for the permission to send input", async () => {
    const calls = recordCalls("denied");
    await expect(requestInputPermission()).resolves.toBe("denied");
    expect(calls).toEqual([["input_request_permission", {}]]);
  });

  it("lists the sources", async () => {
    const sources: SourceList = {
      monitors: [
        {
          id: 1,
          name: "Sample monitor 1",
          stableKey: "sample-monitor-1",
          bounds: { x: 0, y: 0, width: 1920, height: 1080 },
          scalePercent: 100,
          primary: true,
        },
      ],
      windows: [],
    };
    const calls = recordCalls(sources);
    await expect(listSources()).resolves.toEqual(sources);
    expect(calls).toEqual([["sources_list", {}]]);
  });
});

describe("first start, help and update commands", () => {
  it("sends each under its own name", async () => {
    const calls = recordCalls(null);
    await wereLayoutsLeftClosed();
    await isOnboardingNeeded();
    await finishOnboarding();
    await openPermissionSettings("screenRecording");
    await restartApp();
    await openLogs();
    await openLicenses();
    await getUpdateStatus();
    await checkForUpdate();
    await downloadUpdate();
    await installUpdate();
    expect(calls).toEqual([
      ["layouts_left_closed", {}],
      ["onboarding_needed", {}],
      ["onboarding_finish", {}],
      ["permission_settings_open", { permission: "screenRecording" }],
      ["app_restart", {}],
      ["logs_open", {}],
      ["licenses_open", {}],
      ["update_status", {}],
      ["update_check", {}],
      ["update_download", {}],
      ["update_install", {}],
    ]);
  });
});

describe("overlay commands", () => {
  it("lists the overlays", async () => {
    const calls = recordCalls([overlay]);
    await expect(listOverlays()).resolves.toEqual([overlay]);
    expect(calls).toEqual([["overlay_list", {}]]);
  });

  it("creates an overlay under the argument name the command expects", async () => {
    const calls = recordCalls(overlay);
    const request = { target: { kind: "window", id: 101 } } as const;
    await expect(createOverlay(request)).resolves.toEqual(overlay);
    expect(calls).toEqual([["overlay_create", { request }]]);
  });

  it("sends a partial change, including a crop that is cleared", async () => {
    const calls = recordCalls({ ...overlay, frozen: true, state: "frozen" });
    const next = await updateOverlay(3, { frozen: true, crop: null });
    expect(calls).toEqual([["overlay_update", { id: 3, patch: { frozen: true, crop: null } }]]);
    expect(next.state).toBe("frozen");
  });

  it("closes an overlay", async () => {
    const calls = recordCalls(null);
    await expect(closeOverlay(3)).resolves.toBeNull();
    expect(calls).toEqual([["overlay_close", { id: 3 }]]);
  });

  it("switches privacy mode and brings overlays back on screen", async () => {
    const calls = recordCalls(true);
    await expect(setPrivacyMode(true)).resolves.toBe(true);
    await expect(getPrivacyMode()).resolves.toBe(true);
    await expect(bringOverlaysOnScreen()).resolves.toBe(true);
    expect(calls).toEqual([
      ["privacy_mode_set", { on: true }],
      ["privacy_mode_get", {}],
      ["overlays_bring_on_screen", {}],
    ]);
  });

  it("passes a refusal through as a command error", async () => {
    const rejection: CommandError = {
      code: "sourceRefused",
      message: "The system does not allow this window or monitor to be captured.",
    };
    mockIPC(() => {
      throw rejection;
    });
    const error = await createOverlay({ target: { kind: "window", id: 7 } }).catch(
      (e: unknown) => e,
    );
    expect(isCommandError(error)).toBe(true);
    expect(error).toEqual(rejection);
  });
});
