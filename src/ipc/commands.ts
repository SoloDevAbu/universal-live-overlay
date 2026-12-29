/**
 * Typed wrappers around every Tauri command. Components call these and never
 * `invoke` directly, so a command's name, arguments and result type are
 * declared in exactly one place. The types come from Rust (see ./bindings).
 *
 * Live video frames never pass through here: they stay in the native
 * capture and rendering pipeline.
 */
import { invoke } from "@tauri-apps/api/core";
import type { AddedAgent } from "./bindings/AddedAgent";
import type { AgentsStatus } from "./bindings/AgentsStatus";
import type { AppInfo } from "./bindings/AppInfo";
import type { CaptureStatus } from "./bindings/CaptureStatus";
import type { CaptureTarget } from "./bindings/CaptureTarget";
import type { CommandError } from "./bindings/CommandError";
import type { CreateOverlay } from "./bindings/CreateOverlay";
import type { LayoutDetails } from "./bindings/LayoutDetails";
import type { LayoutInfo } from "./bindings/LayoutInfo";
import type { LayoutItemInfo } from "./bindings/LayoutItemInfo";
import type { LayoutRestoreResult } from "./bindings/LayoutRestoreResult";
import type { LicenseStatus } from "./bindings/LicenseStatus";
import type { OverlayId } from "./bindings/OverlayId";
import type { OverlayInfo } from "./bindings/OverlayInfo";
import type { OverlayPatch } from "./bindings/OverlayPatch";
import type { PermissionState } from "./bindings/PermissionState";
import type { Settings } from "./bindings/Settings";
import type { SettingsPatch } from "./bindings/SettingsPatch";
import type { ShortcutInfo } from "./bindings/ShortcutInfo";
import type { ShortcutStatus } from "./bindings/ShortcutStatus";
import type { SourceCandidate } from "./bindings/SourceCandidate";
import type { SourceList } from "./bindings/SourceList";
import type { StorageStatus } from "./bindings/StorageStatus";
import type { SystemPermission } from "./bindings/SystemPermission";
import type { UpdateStatus } from "./bindings/UpdateStatus";

export type {
  AddedAgent,
  AgentsStatus,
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
  UpdateStatus,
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

// Overlays that lost their source, and saved layouts (Phase 8).

export type {
  CaptureTarget,
  LayoutDetails,
  LayoutInfo,
  LayoutItemInfo,
  LayoutRestoreResult,
  SourceCandidate,
};

/** The sources the user can give an overlay that lost its own, the likeliest first. */
export function listRecoveryCandidates(id: OverlayId): Promise<SourceCandidate[]> {
  return invoke<SourceCandidate[]>("overlay_recovery_candidates", { id });
}

/**
 * Gives a lost overlay the source the user picked. Without `target` it gets
 * its own source back, and the call rejects with `sourceUnavailable` unless
 * that is there beyond doubt: then let the user pick one.
 */
export function reconnectOverlay(id: OverlayId, target?: CaptureTarget): Promise<OverlayInfo> {
  return invoke<OverlayInfo>("overlay_reconnect", { id, target: target ?? null });
}

/** Every saved layout in the user's order. Later changes arrive as "layouts:changed". */
export function listLayouts(): Promise<LayoutInfo[]> {
  return invoke<LayoutInfo[]>("layouts_list");
}

/**
 * Saves the named overlays as a new layout. Rejects with `layoutNameTaken`
 * when another layout has the name, and with `invalidInput` for an empty or
 * too long one.
 */
export function saveLayout(name: string, overlays: OverlayId[]): Promise<LayoutInfo> {
  return invoke<LayoutInfo>("layout_save", { name, overlays });
}

/** Replaces what a layout holds with the named overlays. */
export function updateLayout(id: number, overlays: OverlayId[]): Promise<LayoutInfo> {
  return invoke<LayoutInfo>("layout_update", { id, overlays });
}

/** Rejects like `saveLayout`. */
export function renameLayout(id: number, name: string): Promise<LayoutInfo> {
  return invoke<LayoutInfo>("layout_rename", { id, name });
}

/** Puts the layouts in this order. `ids` has to name every one of them. */
export function reorderLayouts(ids: number[]): Promise<LayoutInfo[]> {
  return invoke<LayoutInfo[]>("layouts_reorder", { ids });
}

export function deleteLayout(id: number): Promise<void> {
  return invoke<void>("layout_delete", { id });
}

/** What is saved in a layout. */
export function getLayoutDetails(id: number): Promise<LayoutDetails> {
  return invoke<LayoutDetails>("layout_details", { id });
}

/** Takes one overlay out of a layout and resolves with what is left. */
export function removeLayoutItem(id: number, item: number): Promise<LayoutDetails> {
  return invoke<LayoutDetails>("layout_item_remove", { id, item });
}

/**
 * Opens the overlays of a layout in place of the ones that are open, or
 * beside them with `keepOpen`. An overlay whose source is not found beyond
 * doubt opens as lost and is not on the screen until its source is there.
 */
export function restoreLayout(id: number, keepOpen: boolean): Promise<LayoutRestoreResult> {
  return invoke<LayoutRestoreResult>("layout_restore", { id, keepOpen });
}

/**
 * Whether the last layout was left closed at this start, although the user
 * wants it opened, because the app ended while it opened it the last time.
 * True once: whoever asks tells the user.
 */
export function wereLayoutsLeftClosed(): Promise<boolean> {
  return invoke<boolean>("layouts_left_closed");
}

// First start, permissions, help and updates (Phase 11).

/** Whether to show the introduction: the user has neither finished nor skipped it. */
export function isOnboardingNeeded(): Promise<boolean> {
  return invoke<boolean>("onboarding_needed");
}

/**
 * Records that the user has finished or skipped the introduction. From now on
 * the app may look for updates by itself, if the setting is on.
 */
export function finishOnboarding(): Promise<void> {
  return invoke<void>("onboarding_finish");
}

/**
 * Opens the page of the system settings where the user gives the permission.
 * Rejects with `unsupported` on a system that does not ask for it.
 */
export function openPermissionSettings(permission: SystemPermission): Promise<void> {
  return invoke<void>("permission_settings_open", { permission });
}

/** Closes every overlay and starts the app again. A new permission takes effect then. */
export function restartApp(): Promise<void> {
  return invoke<void>("app_restart");
}

/** Shows the folder with the log file. The app never sends it anywhere. */
export function openLogs(): Promise<void> {
  return invoke<void>("logs_open");
}

/** Shows the licenses of the software the app contains, in the system's text viewer. */
export function openLicenses(): Promise<void> {
  return invoke<void>("licenses_open");
}

/** How far an update is. Later changes arrive as "updates:changed". */
export function getUpdateStatus(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>("update_status");
}

/**
 * Looks for a new version now. Resolves at once; the answer arrives as
 * "updates:changed". Rejects with `updatesOff` when the setting is off and
 * with `unsupported` in a build without updates. So does the next one.
 */
export function checkForUpdate(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>("update_check");
}

/** Downloads the new version that was found. */
export function downloadUpdate(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>("update_download");
}

/** Closes every overlay, installs the downloaded version and starts it. */
export function installUpdate(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>("update_install");
}

// AI agents.

/** Who may come in, what they did and the open question. Later changes arrive as "agents:changed". */
export function getAgentsStatus(): Promise<AgentsStatus> {
  return invoke<AgentsStatus>("agents_status");
}

/** Lets another agent in. Its key is in the answer and never again. */
export function addAgent(name: string): Promise<AddedAgent> {
  return invoke<AddedAgent>("agent_add", { name });
}

/** Takes an agent's key away and ends its connections. */
export function removeAgent(id: number): Promise<AgentsStatus> {
  return invoke<AgentsStatus>("agent_remove", { id });
}

/** The user's answer to the question with this id. Rejects when it is no longer open. */
export function answerAgent(id: number, allow: boolean): Promise<void> {
  return invoke<void>("agent_consent_answer", { id, allow });
}

/** Lets the agents go on after emergency recovery has stopped them. */
export function resumeAgents(): Promise<AgentsStatus> {
  return invoke<AgentsStatus>("agents_resume");
}
