/**
 * Typed wrappers around every Tauri command. Components call these and never
 * `invoke` directly, so a command's name, arguments and result type are
 * declared in exactly one place. The types come from Rust (see ./bindings).
 *
 * Live video frames never pass through here: they stay in the native
 * capture and rendering pipeline.
 */
import { invoke } from "@tauri-apps/api/core";
import type { AppInfo } from "./bindings/AppInfo";
import type { CommandError } from "./bindings/CommandError";
import type { Settings } from "./bindings/Settings";
import type { SettingsPatch } from "./bindings/SettingsPatch";
import type { StorageStatus } from "./bindings/StorageStatus";

export type { AppInfo, CommandError, Settings, SettingsPatch, StorageStatus };

/** Narrows an unknown rejection to the error shape every command returns. */
export function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as CommandError).code === "string" &&
    typeof (value as CommandError).message === "string"
  );
}

export function getAppInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("app_info");
}

/**
 * How the settings database came up at startup. Anything other than `ok`
 * should be shown to the user once: their data was set aside, or changes
 * made in this session will not be saved.
 */
export function getStorageStatus(): Promise<StorageStatus> {
  return invoke<StorageStatus>("storage_status");
}

/**
 * Call after the user has been shown that their damaged database was
 * replaced (`recoveredFromCorruption`). Until then every start reports it.
 */
export function acknowledgeStorageRecovery(): Promise<StorageStatus> {
  return invoke<StorageStatus>("storage_acknowledge_recovery");
}

export function getSettings(): Promise<Settings> {
  return invoke<Settings>("settings_get");
}

/**
 * Changes only the settings named in `patch` and resolves with all settings.
 * Rejects with code `invalidInput` when a value is out of range; nothing is
 * saved in that case.
 */
export function updateSettings(patch: SettingsPatch): Promise<Settings> {
  return invoke<Settings>("settings_update", { patch });
}

/** Puts every setting back to its default and resolves with the defaults. */
export function resetSettings(): Promise<Settings> {
  return invoke<Settings>("settings_reset");
}
