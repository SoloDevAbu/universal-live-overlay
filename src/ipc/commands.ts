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
import type { CaptureStatus } from "./bindings/CaptureStatus";
import type { CommandError } from "./bindings/CommandError";
import type { CreateOverlay } from "./bindings/CreateOverlay";
import type { OverlayId } from "./bindings/OverlayId";
import type { OverlayInfo } from "./bindings/OverlayInfo";
import type { OverlayPatch } from "./bindings/OverlayPatch";
import type { PermissionState } from "./bindings/PermissionState";
import type { Settings } from "./bindings/Settings";
import type { SettingsPatch } from "./bindings/SettingsPatch";
import type { SourceList } from "./bindings/SourceList";
import type { StorageStatus } from "./bindings/StorageStatus";

export type {
  AppInfo,
  CaptureStatus,
  CommandError,
  CreateOverlay,
  OverlayId,
  OverlayInfo,
  OverlayPatch,
  PermissionState,
  Settings,
  SettingsPatch,
  SourceList,
  StorageStatus,
};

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

/** What the system can capture and whether the app is allowed to. */
export function getCaptureStatus(): Promise<CaptureStatus> {
  return invoke<CaptureStatus>("capture_status");
}

/**
 * Asks the user for the permission to capture the screen. Call it only from
 * a button the user pressed: the system shows its prompt once.
 */
export function requestCapturePermission(): Promise<PermissionState> {
  return invoke<PermissionState>("capture_request_permission");
}

/**
 * The monitors and windows that can be captured right now. Titles and
 * application names are for display only and must never be logged. Rejects
 * with `permissionDenied` or `unsupported`.
 */
export function listSources(): Promise<SourceList> {
  return invoke<SourceList>("sources_list");
}

/** Every overlay, oldest first. Later changes arrive as "overlays:changed". */
export function listOverlays(): Promise<OverlayInfo[]> {
  return invoke<OverlayInfo[]>("overlay_list");
}

/**
 * Creates an overlay. Everything the request leaves out comes from the
 * settings. Rejects with `sourceUnavailable` when the window or monitor is
 * gone, `sourceRefused` when the system will not capture it,
 * `permissionDenied`, or `invalidInput`.
 */
export function createOverlay(request: CreateOverlay): Promise<OverlayInfo> {
  return invoke<OverlayInfo>("overlay_create", { request });
}

/**
 * Changes the fields named in `patch`: all of them take effect or none.
 * `crop: null` shows the whole source again; `target` moves the overlay to
 * another source, or retries the same one after it was lost.
 */
export function updateOverlay(id: OverlayId, patch: OverlayPatch): Promise<OverlayInfo> {
  return invoke<OverlayInfo>("overlay_update", { id, patch });
}

/** Closes an overlay. Rejects with `notFound` when it is already gone. */
export function closeOverlay(id: OverlayId): Promise<void> {
  return invoke<void>("overlay_close", { id });
}

/**
 * Moves every overlay that is on no monitor any more back onto one, for
 * after a monitor was disconnected. Resolves to whether any had to be moved.
 */
export function bringOverlaysOnScreen(): Promise<boolean> {
  return invoke<boolean>("overlays_bring_on_screen");
}

/**
 * Whether privacy mode is on. While it is, overlays marked `sensitive` are
 * hidden (`hiddenByPrivacyMode` in their info) and come back when it is
 * switched off. It is not saved: the app starts with it off.
 */
export function getPrivacyMode(): Promise<boolean> {
  return invoke<boolean>("privacy_mode_get");
}

/** Switches privacy mode. Resolves to what it is then. */
export function setPrivacyMode(on: boolean): Promise<boolean> {
  return invoke<boolean>("privacy_mode_set", { on });
}
