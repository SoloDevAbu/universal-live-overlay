import { mockIPC } from "@tauri-apps/api/mocks";
import { describe, expect, it } from "vitest";
import type { CommandError, Settings, StorageStatus } from "./commands";
import {
  acknowledgeStorageRecovery,
  getSettings,
  getStorageStatus,
  isCommandError,
  resetSettings,
  updateSettings,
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
