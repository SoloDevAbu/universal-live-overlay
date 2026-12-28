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
import type { LicenseStatus } from "./bindings/LicenseStatus";
import type { OverlayId } from "./bindings/OverlayId";
import type { OverlayInfo } from "./bindings/OverlayInfo";
import type { OverlayPatch } from "./bindings/OverlayPatch";
import type { PermissionState } from "./bindings/PermissionState";
import type { Settings } from "./bindings/Settings";
import type { SettingsPatch } from "./bindings/SettingsPatch";
import type { ShortcutInfo } from "./bindings/ShortcutInfo";
import type { ShortcutStatus } from "./bindings/ShortcutStatus";
import type { SourceList } from "./bindings/SourceList";
import type { StorageStatus } from "./bindings/StorageStatus";

export type {
  AppInfo,
  CaptureStatus,
  CommandError,
  CreateOverlay,
  LicenseStatus,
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
 * Asks the user for the permission to send input to other applications,
 * which interactive mode needs on macOS. Call it only from a button the user
 * pressed. The user grants it in the system's settings, so the answer is
 * usually still `denied`; ask `getCaptureStatus` again later.
 */
export function requestInputPermission(): Promise<PermissionState> {
  return invoke<PermissionState>("input_request_permission");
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
 * `permissionDenied`, `invalidInput`, or `needsPro` when the free version
 * does not include it (see "License" below).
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

// License (Phase 9). Any command that switches something on rejects with
// `needsPro` when the current tier does not include it; the message says
// what. Switching off, hiding, closing and emergency recovery never do.

/** What this copy of the app includes, and the license it uses, if any. */
export function getLicenseStatus(): Promise<LicenseStatus> {
  return invoke<LicenseStatus>("license_status");
}

/**
 * Checks a license key on this computer and switches Pro on. Rejects with
 * `licenseInvalid`, changing nothing, when the key is not accepted.
 */
export function activateLicense(key: string): Promise<LicenseStatus> {
  return invoke<LicenseStatus>("license_activate", { key });
}

/** Takes the license key off this device. Overlays, settings and shortcuts stay as they are. */
export function removeLicense(): Promise<LicenseStatus> {
  return invoke<LicenseStatus>("license_remove");
}

// Keyboard shortcuts and emergency recovery (Phase 7).

export type { ShortcutInfo, ShortcutStatus };

/**
 * Every action with its shortcut, the global ones first, and whether the
 * system accepted it. Later changes arrive as "shortcuts:changed".
 */
export function listShortcuts(): Promise<ShortcutInfo[]> {
  return invoke<ShortcutInfo[]>("shortcuts_list");
}

/**
 * Gives `action` the combination `accelerator` (spelled like
 * "Ctrl+Alt+Shift+H", see lib/shortcut.ts), or no shortcut with `null`.
 * Resolves with every shortcut. Rejects, changing nothing, with
 * `shortcutTaken` when another action has the combination and `takeOver` is
 * not set (always when that action is emergency recovery),
 * `shortcutUnavailable` when the system refuses it, usually because another
 * program has it, `invalidInput` for a combination that cannot be a global
 * shortcut or an attempt to remove the emergency shortcut, and `notFound`
 * for an overlay that is gone.
 */
export function setShortcut(
  action: string,
  accelerator: string | null,
  takeOver = false,
): Promise<ShortcutInfo[]> {
  return invoke<ShortcutInfo[]>("shortcut_set", { action, accelerator, takeOver });
}

/**
 * Puts one action back to its default shortcut; an overlay then has none.
 * Rejects with `shortcutTaken` when another action uses that default now.
 */
export function resetShortcut(action: string): Promise<ShortcutInfo[]> {
  return invoke<ShortcutInfo[]>("shortcut_reset", { action });
}

/** Puts every action back to its default and removes the shortcuts of single overlays. */
export function resetAllShortcuts(): Promise<ShortcutInfo[]> {
  return invoke<ShortcutInfo[]>("shortcuts_reset_all");
}

/**
 * Emergency recovery from a button: turns click-through off everywhere and
 * hides every overlay. Resolves at once; the result arrives as
 * "overlays:changed". The emergency shortcut and the tray menu do the same
 * without this window.
 */
export function emergencyRecover(): Promise<void> {
  return invoke<void>("overlays_emergency_recover");
}

/**
 * Tells the native side that the shortcut editor waits for keys (or stopped
 * waiting). A combination the app has registered never reaches this window,
 * so while recording it arrives as "shortcuts:recorded" and its action does
 * not run. Recording ends by itself after a minute; ask again to keep it.
 */
export function setShortcutRecording(active: boolean): Promise<void> {
  return invoke<void>("shortcuts_set_recording", { active });
}
