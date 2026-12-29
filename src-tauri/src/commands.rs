//! Tauri commands. Each one is a thin adapter: argument and result types live
//! in `ulo_core`, and the matching TypeScript wrapper is in
//! `src/ipc/commands.ts`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use tauri::path::BaseDirectory;
use tauri::{AppHandle, Manager, Runtime, State};
use ulo_core::agent::{AddedAgent, AgentsStatus};
use ulo_core::engine::{
    CaptureTarget, CreateOverlay, OverlayId, OverlayInfo, OverlayPatch, PermissionState,
    SourceCandidate, SourceList,
};
use ulo_core::ipc::{
    AppInfo, CaptureStatus, CommandError, ErrorCode, Platform, StorageHealth, StorageStatus,
    SystemPermission,
};
use ulo_core::layout::{LayoutDetails, LayoutInfo, LayoutRestoreResult};
use ulo_core::plan::{Feature, LicenseStatus};
use ulo_core::shortcuts::{Accelerator, ShortcutAction, ShortcutInfo};
use ulo_core::update::UpdateStatus;
use ulo_core::{Settings, SettingsPatch};
use ulo_storage::{Fact, Storage, StorageError};

use crate::actions::{ActionQueue, Job};
use crate::agents::AgentService;
use crate::layouts::{By, LayoutService};
use crate::licensing::{Licensing, needs_pro};
use crate::overlays::OverlayService;
use crate::shortcuts::ShortcutService;
use crate::startup::AutoLaunch;
use crate::state::AppState;
use crate::updates::UpdateService;
use crate::{Restarter, SystemOpener, finish_introduction, introduction_done};

/// The engine as commands receive it.
type Host<'a> = State<'a, Arc<dyn OverlayService>>;

type CommandResult<T> = Result<T, CommandError>;

/// Runs the work of a command. Every command goes through this: Tauri never
/// answers one that panics, and the window would wait for the answer for
/// ever.
fn guarded<T>(work: impl FnOnce() -> CommandResult<T>) -> CommandResult<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| {
        tracing::error!("a command failed unexpectedly");
        Err(CommandError::new(
            ErrorCode::Internal,
            "Something went wrong. Please try again.",
        ))
    })
}

/// Turns a storage failure into what the frontend may see. A rejected
/// setting names the field and its range, which is safe to show. Everything
/// else is logged here and reported with a fixed message.
fn storage_error(err: StorageError) -> CommandError {
    match err {
        StorageError::InvalidSettings(reason) => {
            CommandError::new(ErrorCode::InvalidInput, reason.to_string())
        }
        other => {
            // The error's own text can hold the database path or stored values.
            tracing::error!(error = %other.log_safe(), "settings database error");
            CommandError::new(
                ErrorCode::Storage,
                "Could not access the settings database.",
            )
        }
    }
}

fn build_app_info(storage: &Storage, capture_supported: bool) -> CommandResult<AppInfo> {
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        platform: Platform::current(),
        arch: std::env::consts::ARCH.to_owned(),
        capture_supported,
        schema_version: storage.schema_version().map_err(storage_error)?,
    })
}

/// Asks the engine first and the database second, never one while holding
/// the other: see `AppState::settings_order`.
#[tauri::command(async)]
pub fn app_info(state: State<'_, AppState>, host: Host<'_>) -> CommandResult<AppInfo> {
    guarded(|| {
        let capture_supported = host.status().capabilities.capture_supported;
        build_app_info(&state.storage(), capture_supported)
    })
}

/// How the settings database came up at startup. The frontend asks once and
/// tells the user when data was set aside or will not be saved.
#[tauri::command]
pub fn storage_status(state: State<'_, AppState>) -> CommandResult<StorageStatus> {
    guarded(|| Ok(state.storage_status()))
}

/// Call after the user has been shown that their damaged database was
/// replaced. Later starts then report a normal database again.
#[tauri::command]
pub fn storage_acknowledge_recovery(state: State<'_, AppState>) -> CommandResult<StorageStatus> {
    guarded(|| state.acknowledge_storage_recovery().map_err(storage_error))
}

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> CommandResult<Settings> {
    guarded(|| state.storage().settings().load().map_err(storage_error))
}

/// Changes the settings named in `patch` and returns all settings.
#[tauri::command(async)]
pub fn settings_update(
    state: State<'_, AppState>,
    host: Host<'_>,
    auto_launch: State<'_, Arc<dyn AutoLaunch>>,
    licensing: State<'_, Arc<Licensing>>,
    updates: Updates<'_>,
    agents: AgentsState<'_>,
    patch: SettingsPatch,
) -> CommandResult<Settings> {
    guarded(|| {
        let _in_order = state.settings_order();
        let before = state.storage().settings().load().map_err(storage_error)?;
        // A patch that is out of range is refused with its reason below.
        if let Ok(after) = before.with_patch(&patch) {
            licensing
                .capabilities()
                .check_settings(&before, &after)
                .map_err(needs_pro)?;
        }
        change_settings(
            &state,
            &host,
            auto_launch.as_ref(),
            &updates,
            &agents,
            patch.launch_at_startup,
            |storage| storage.settings().update(&patch),
        )
    })
}

/// Puts every setting back to its default and returns the defaults.
#[tauri::command(async)]
pub fn settings_reset(
    state: State<'_, AppState>,
    host: Host<'_>,
    auto_launch: State<'_, Arc<dyn AutoLaunch>>,
    updates: Updates<'_>,
    agents: AgentsState<'_>,
) -> CommandResult<Settings> {
    guarded(|| {
        let _in_order = state.settings_order();
        change_settings(
            &state,
            &host,
            auto_launch.as_ref(),
            &updates,
            &agents,
            Some(Settings::default().launch_at_startup),
            |storage| storage.settings().reset(),
        )
    })
}

/// Saves changed settings and applies them where they take effect outside
/// the database: the capture engine, the update check, the door for AI
/// agents and the system's startup entry.
/// `launch_at_startup` is what the change makes of that setting, if it
/// touches it. The caller holds `AppState::settings_order`.
///
/// The system's entry is changed first, because that is the step that can
/// be refused: a refused change then fails with nothing saved, as every
/// other failure of these commands does.
fn change_settings(
    state: &AppState,
    host: &Arc<dyn OverlayService>,
    auto_launch: &dyn AutoLaunch,
    updates: &UpdateService,
    agents: &Arc<AgentService>,
    launch_at_startup: Option<bool>,
    change: impl FnOnce(&Storage) -> Result<Settings, StorageError>,
) -> CommandResult<Settings> {
    let before = state
        .storage()
        .settings()
        .load()
        .map_err(storage_error)?
        .launch_at_startup;
    let entry_change = launch_at_startup.filter(|wanted| *wanted != before);
    if let Some(wanted) = entry_change
        && auto_launch.set(wanted).is_err()
    {
        return Err(CommandError::new(
            ErrorCode::Internal,
            "The system did not let the app change whether it starts at sign-in.",
        ));
    }
    let saved = change(&state.storage());
    let settings = match saved {
        Ok(settings) => settings,
        Err(error) => {
            // Nothing was saved, so the entry goes back too.
            if entry_change.is_some() && auto_launch.set(before).is_err() {
                tracing::warn!("could not put the startup entry back");
            }
            return Err(storage_error(error));
        }
    };
    host.apply_settings(&settings);
    updates.set_allowed(settings.check_for_updates);
    agents.set_wanted(settings.agent_control);
    Ok(settings)
}

// Everything below reaches the capture engine. These commands are `async` so
// that Tauri runs them on a worker thread: a backend may wait for the main
// thread, which must therefore never be the one calling it.

/// What the system can capture and whether the app is allowed to.
#[tauri::command(async)]
pub fn capture_status(host: Host<'_>) -> CommandResult<CaptureStatus> {
    guarded(|| Ok(host.status()))
}

/// Asks the user for the permission to capture the screen. Only call this
/// when the user pressed a button for it.
#[tauri::command(async)]
pub fn capture_request_permission(host: Host<'_>) -> CommandResult<PermissionState> {
    guarded(|| Ok(host.request_permission()))
}

/// Asks the user for the permission to send input to other applications,
/// which interactive mode needs. Only call this when the user pressed a
/// button for it.
#[tauri::command(async)]
pub fn input_request_permission(host: Host<'_>) -> CommandResult<PermissionState> {
    guarded(|| Ok(host.request_input_permission()))
}

/// The monitors and windows that can be captured right now.
#[tauri::command(async)]
pub fn sources_list(host: Host<'_>) -> CommandResult<SourceList> {
    guarded(|| host.sources())
}

#[tauri::command(async)]
pub fn overlay_list(host: Host<'_>) -> CommandResult<Vec<OverlayInfo>> {
    guarded(|| Ok(host.overlays()))
}

/// Creates an overlay. Everything the request leaves out comes from the settings.
#[tauri::command(async)]
pub fn overlay_create(host: Host<'_>, request: CreateOverlay) -> CommandResult<OverlayInfo> {
    guarded(|| host.create(&request))
}

/// Changes the fields named in `patch`. All of them take effect or none.
#[tauri::command(async)]
pub fn overlay_update(
    host: Host<'_>,
    id: OverlayId,
    patch: OverlayPatch,
) -> CommandResult<OverlayInfo> {
    guarded(|| host.update(id, &patch))
}

#[tauri::command(async)]
pub fn overlay_close(host: Host<'_>, id: OverlayId) -> CommandResult<()> {
    guarded(|| host.close(id))
}

/// The sources the user can pick for an overlay that lost its own, the
/// likeliest first.
#[tauri::command(async)]
pub fn overlay_recovery_candidates(
    host: Host<'_>,
    id: OverlayId,
) -> CommandResult<Vec<SourceCandidate>> {
    guarded(|| host.recovery_candidates(id))
}

/// Gives an overlay that lost its source the one named by `target`. Without
/// a target it gets its own source back, and fails with `sourceUnavailable`
/// unless that is there beyond doubt; the user then picks one.
#[tauri::command(async)]
pub fn overlay_reconnect(
    host: Host<'_>,
    id: OverlayId,
    target: Option<CaptureTarget>,
) -> CommandResult<OverlayInfo> {
    guarded(|| host.reconnect(id, target))
}

/// Moves every overlay that is on no monitor any more back onto one, for
/// after a monitor was disconnected. Returns whether any had to be moved.
#[tauri::command(async)]
pub fn overlays_bring_on_screen(host: Host<'_>) -> CommandResult<bool> {
    guarded(|| host.bring_on_screen())
}

/// Whether privacy mode is on. While it is, overlays marked sensitive are
/// hidden; they come back when it is switched off.
#[tauri::command(async)]
pub fn privacy_mode_get(host: Host<'_>) -> CommandResult<bool> {
    guarded(|| Ok(host.privacy_mode()))
}

/// Switches privacy mode and returns what it is then. It is not saved: the
/// app starts with it off.
#[tauri::command(async)]
pub fn privacy_mode_set(host: Host<'_>, on: bool) -> CommandResult<bool> {
    guarded(|| host.set_privacy_mode(on))
}

/// Emergency recovery, for a button in the interface: turns click-through
/// off everywhere and hides every overlay. The same action as the emergency
/// shortcut and the tray item, which do not need the interface. Returns at
/// once; the result arrives with the "overlays changed" event.
#[tauri::command]
pub fn overlays_emergency_recover(actions: State<'_, ActionQueue>) -> CommandResult<()> {
    guarded(|| {
        actions.send(Job::Run {
            action: ShortcutAction::Emergency,
            pointer: None,
        });
        Ok(())
    })
}

// The shortcut commands register with the system, which waits for the main
// thread, so they are `async` like the engine's.

type Shortcuts<'a> = State<'a, Arc<ShortcutService>>;

/// Reads the name of an action. An overlay's action only exists while the
/// overlay does.
fn shortcut_action(host: &Arc<dyn OverlayService>, id: &str) -> CommandResult<ShortcutAction> {
    let action = ShortcutAction::from_id(id).ok_or_else(|| {
        CommandError::new(ErrorCode::InvalidInput, "There is no such shortcut action.")
    })?;
    if let ShortcutAction::ToggleOverlay(overlay) = action
        && !host
            .overlays()
            .iter()
            .any(|info| info.id == overlay && !info.preview)
    {
        return Err(CommandError::new(
            ErrorCode::NotFound,
            "This overlay no longer exists.",
        ));
    }
    Ok(action)
}

/// What this copy of the app includes, and the license it runs on.
#[tauri::command]
pub fn license_status(licensing: State<'_, Arc<Licensing>>) -> CommandResult<LicenseStatus> {
    guarded(|| Ok(licensing.status()))
}

/// Takes a license key and switches Pro on. Fails with `licenseInvalid`,
/// changing nothing, when the key is not accepted.
#[tauri::command(async)]
pub fn license_activate(
    licensing: State<'_, Arc<Licensing>>,
    agents: AgentsState<'_>,
    key: String,
) -> CommandResult<LicenseStatus> {
    guarded(|| {
        let status = licensing.activate(&key)?;
        agents.refresh();
        Ok(status)
    })
}

/// Takes the license key off this device. Overlays, settings and shortcuts
/// stay as they are.
#[tauri::command(async)]
pub fn license_remove(
    licensing: State<'_, Arc<Licensing>>,
    agents: AgentsState<'_>,
) -> CommandResult<LicenseStatus> {
    guarded(|| {
        let status = licensing.remove()?;
        agents.refresh();
        Ok(status)
    })
}

/// Every action with its shortcut and whether the system accepted it.
#[tauri::command(async)]
pub fn shortcuts_list(shortcuts: Shortcuts<'_>) -> CommandResult<Vec<ShortcutInfo>> {
    guarded(|| Ok(shortcuts.list()))
}

/// Gives `action` the combination `accelerator`, or no shortcut with
/// `null`. When another action has the combination, `takeOver` moves it
/// here; without it the command fails with `shortcutTaken`. Fails with
/// `shortcutUnavailable` when the system refuses the combination, and with
/// `needsPro` when choosing one is not included. Returns every
/// shortcut; nothing is changed on failure.
#[tauri::command(async)]
pub fn shortcut_set(
    shortcuts: Shortcuts<'_>,
    host: Host<'_>,
    licensing: State<'_, Arc<Licensing>>,
    action: String,
    accelerator: Option<String>,
    take_over: Option<bool>,
) -> CommandResult<Vec<ShortcutInfo>> {
    guarded(|| {
        let action = shortcut_action(&host, &action)?;
        let accelerator = accelerator
            .map(|text| text.parse::<Accelerator>())
            .transpose()
            .map_err(|error| CommandError::new(ErrorCode::InvalidInput, error.to_string()))?;
        licensing
            .capabilities()
            .check_shortcut(action, accelerator)
            .map_err(needs_pro)?;
        let list = shortcuts.set(action, accelerator, take_over.unwrap_or(false))?;
        // The overlay may have closed while its shortcut was being saved, after
        // the check above and after the clean-up its closing asked for.
        if let ShortcutAction::ToggleOverlay(overlay) = action {
            let existing: Vec<OverlayId> = host.overlays().iter().map(|info| info.id).collect();
            if !existing.contains(&overlay) {
                shortcuts.retain_overlays(&existing);
                return Err(CommandError::new(
                    ErrorCode::NotFound,
                    "This overlay no longer exists.",
                ));
            }
        }
        Ok(list)
    })
}

/// Puts one action back to its default shortcut. An overlay has none.
#[tauri::command(async)]
pub fn shortcut_reset(
    shortcuts: Shortcuts<'_>,
    host: Host<'_>,
    action: String,
) -> CommandResult<Vec<ShortcutInfo>> {
    guarded(|| shortcuts.reset(shortcut_action(&host, &action)?))
}

/// Puts every action back to its default and removes the shortcuts of
/// single overlays.
#[tauri::command(async)]
pub fn shortcuts_reset_all(shortcuts: Shortcuts<'_>) -> CommandResult<Vec<ShortcutInfo>> {
    guarded(|| shortcuts.reset_all())
}

// Saving and restoring layouts asks the engine, and restoring one also
// registers shortcuts, so all of these are `async`.

type Layouts<'a> = State<'a, Arc<LayoutService>>;

/// Every saved layout, in the user's order.
#[tauri::command(async)]
pub fn layouts_list(layouts: Layouts<'_>) -> CommandResult<Vec<LayoutInfo>> {
    guarded(|| layouts.list())
}

/// Saves the named overlays as a new layout. Saving, changing and opening
/// layouts fail with `needsPro` where the user's version does not include
/// them; looking at them, renaming, ordering and deleting never do.
#[tauri::command(async)]
pub fn layout_save(
    layouts: Layouts<'_>,
    licensing: State<'_, Arc<Licensing>>,
    name: String,
    overlays: Vec<OverlayId>,
) -> CommandResult<LayoutInfo> {
    guarded(|| {
        licensing.require(Feature::SavedLayouts)?;
        layouts.save(&name, &overlays, By::User)
    })
}

/// Replaces what a layout holds with the named overlays.
#[tauri::command(async)]
pub fn layout_update(
    layouts: Layouts<'_>,
    licensing: State<'_, Arc<Licensing>>,
    id: i64,
    overlays: Vec<OverlayId>,
) -> CommandResult<LayoutInfo> {
    guarded(|| {
        licensing.require(Feature::SavedLayouts)?;
        layouts.update(id, &overlays, By::User)
    })
}

#[tauri::command(async)]
pub fn layout_rename(layouts: Layouts<'_>, id: i64, name: String) -> CommandResult<LayoutInfo> {
    guarded(|| layouts.rename(id, &name))
}

/// Puts the layouts in the order of `ids`, which must name every one.
#[tauri::command(async)]
pub fn layouts_reorder(layouts: Layouts<'_>, ids: Vec<i64>) -> CommandResult<Vec<LayoutInfo>> {
    guarded(|| layouts.reorder(&ids))
}

#[tauri::command(async)]
pub fn layout_delete(layouts: Layouts<'_>, id: i64) -> CommandResult<()> {
    guarded(|| layouts.delete(id))
}

/// What is saved in a layout.
#[tauri::command(async)]
pub fn layout_details(layouts: Layouts<'_>, id: i64) -> CommandResult<LayoutDetails> {
    guarded(|| layouts.details(id))
}

/// Takes one overlay out of a layout and returns what is left.
#[tauri::command(async)]
pub fn layout_item_remove(
    layouts: Layouts<'_>,
    id: i64,
    item: i64,
) -> CommandResult<LayoutDetails> {
    guarded(|| layouts.remove_item(id, item))
}

/// Opens the overlays of a layout in place of the ones that are open, or
/// beside them with `keepOpen`. An overlay whose source is not found beyond
/// doubt opens as lost and is not on the screen.
#[tauri::command(async)]
pub fn layout_restore(
    layouts: Layouts<'_>,
    licensing: State<'_, Arc<Licensing>>,
    id: i64,
    keep_open: Option<bool>,
) -> CommandResult<LayoutRestoreResult> {
    guarded(|| {
        licensing.require(Feature::SavedLayouts)?;
        layouts.restore(id, keep_open.unwrap_or(false))
    })
}

/// Whether the last layout was left closed at this start, although the user
/// wants it opened, because the app ended while it opened it the last time.
/// True once: whoever asks tells the user.
#[tauri::command]
pub fn layouts_left_closed(layouts: Layouts<'_>) -> CommandResult<bool> {
    guarded(|| Ok(layouts.take_left_closed()))
}

// First start, help and updates.

/// Whether to show the introduction. Not on a database that only stands in
/// for the user's: they may have seen it long ago.
#[tauri::command]
pub fn onboarding_needed(state: State<'_, AppState>) -> CommandResult<bool> {
    guarded(|| Ok(state.storage_status().health == StorageHealth::Ok && !introduction_done(&state)))
}

/// Call when the user has finished the introduction or skipped it. The app
/// may look for updates by itself from now on, if the setting is on.
#[tauri::command(async)]
pub fn onboarding_finish(state: State<'_, AppState>, updates: Updates<'_>) -> CommandResult<()> {
    guarded(|| {
        finish_introduction(&state);
        if state.storage_status().health != StorageHealth::Ok {
            return Ok(());
        }
        // What the start found can have been a stand-in for settings it could
        // not read. Then the user's switch is not known, and nothing goes
        // online. In order with a change of the switch that is just being
        // saved.
        let _in_order = state.settings_order();
        let settings = state.storage().settings().load();
        if let Ok(settings) = settings {
            updates.set_allowed(settings.check_for_updates);
            updates.may_look_by_itself();
        }
        Ok(())
    })
}

/// Where the user gives the app `permission`. `None` on systems that do not
/// ask for it.
fn permission_settings(platform: Platform, permission: SystemPermission) -> Option<&'static str> {
    match (platform, permission) {
        (Platform::Macos, SystemPermission::ScreenRecording) => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        }
        (Platform::Macos, SystemPermission::Accessibility) => {
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        }
        _ => None,
    }
}

/// Opens the page of the system settings where the user gives `permission`.
#[tauri::command(async)]
pub fn permission_settings_open(
    opener: State<'_, SystemOpener>,
    permission: SystemPermission,
) -> CommandResult<()> {
    guarded(|| {
        let page = permission_settings(Platform::current(), permission).ok_or_else(|| {
            CommandError::new(
                ErrorCode::Unsupported,
                "This system does not ask for this permission.",
            )
        })?;
        if (opener.0)(page.as_ref()) {
            return Ok(());
        }
        Err(CommandError::new(
            ErrorCode::Internal,
            "The system settings could not be opened.",
        ))
    })
}

/// Closes every overlay and starts the app again: a permission that was
/// just given only takes effect then.
#[tauri::command(async)]
pub fn app_restart(
    restarter: State<'_, Restarter>,
    state: State<'_, AppState>,
) -> CommandResult<()> {
    guarded(|| {
        if let Err(error) = state.storage().facts().set(Fact::RestartAsked, "1") {
            tracing::warn!(error = %error.log_safe(), "could not note the restart");
        }
        (restarter.0)();
        Ok(())
    })
}

/// Opens the folder with the log file, for a user who wants to send it to
/// somebody. The app itself never sends it.
#[tauri::command(async)]
pub fn logs_open<R: Runtime>(
    app: AppHandle<R>,
    opener: State<'_, SystemOpener>,
) -> CommandResult<()> {
    guarded(|| {
        let opened = app.path().app_log_dir().is_ok_and(|directory| {
            // Missing only if the log could not be started.
            std::fs::create_dir_all(&directory).is_ok() && (opener.0)(directory.as_os_str())
        });
        if opened {
            return Ok(());
        }
        Err(CommandError::new(
            ErrorCode::Internal,
            "The folder with the log could not be opened.",
        ))
    })
}

/// Shows the licenses of the software the app contains, a text file that is
/// installed with it.
#[tauri::command(async)]
pub fn licenses_open<R: Runtime>(
    app: AppHandle<R>,
    opener: State<'_, SystemOpener>,
) -> CommandResult<()> {
    guarded(|| {
        let opened = app
            .path()
            .resolve(THIRD_PARTY_NOTICES, BaseDirectory::Resource)
            .is_ok_and(|file| (opener.0)(file.as_os_str()));
        if opened {
            return Ok(());
        }
        Err(CommandError::new(
            ErrorCode::Internal,
            "The file with the licenses could not be opened.",
        ))
    })
}

/// Written by `scripts/third-party-notices.mjs` and bundled with the app.
const THIRD_PARTY_NOTICES: &str = "THIRD_PARTY_NOTICES.txt";

type Updates<'a> = State<'a, Arc<UpdateService>>;

#[tauri::command]
pub fn update_status(updates: Updates<'_>) -> CommandResult<UpdateStatus> {
    guarded(|| Ok(updates.status()))
}

/// Looks for a new version now. This and the two commands below return at
/// once; how it goes arrives with the `updates:changed` event. They fail
/// with `updatesOff` when the setting is off and with `unsupported` in a
/// build without updates.
#[tauri::command]
pub fn update_check(updates: Updates<'_>) -> CommandResult<UpdateStatus> {
    guarded(|| updates.check())
}

/// Downloads the new version that was found.
#[tauri::command]
pub fn update_download(updates: Updates<'_>) -> CommandResult<UpdateStatus> {
    guarded(|| updates.download())
}

/// Closes every overlay, installs the downloaded version and starts it.
/// Needs no network, so it also works with the setting off.
#[tauri::command]
pub fn update_install(updates: Updates<'_>) -> CommandResult<UpdateStatus> {
    guarded(|| updates.install())
}

// AI agents.

type AgentsState<'a> = State<'a, Arc<AgentService>>;

/// Who may come in, what they did, and the question that is open.
#[tauri::command(async)]
pub fn agents_status(agents: AgentsState<'_>) -> CommandResult<AgentsStatus> {
    guarded(|| agents.status())
}

/// Lets another agent in. Its key is in the answer and never again.
#[tauri::command(async)]
pub fn agent_add(agents: AgentsState<'_>, name: String) -> CommandResult<AddedAgent> {
    guarded(|| agents.add(&name))
}

/// Takes an agent's key away and ends its connections.
#[tauri::command(async)]
pub fn agent_remove(agents: AgentsState<'_>, id: i64) -> CommandResult<AgentsStatus> {
    guarded(|| agents.remove(id))
}

/// The user's answer to the question with this id. Only the window can call
/// it: agents have no way to a command.
#[tauri::command(async)]
pub fn agent_consent_answer(agents: AgentsState<'_>, id: u32, allow: bool) -> CommandResult<()> {
    guarded(|| agents.answer(id, allow))
}

/// Lets the agents go on after emergency recovery has stopped them.
#[tauri::command(async)]
pub fn agents_resume(agents: AgentsState<'_>) -> CommandResult<AgentsStatus> {
    guarded(|| agents.resume())
}

#[cfg(test)]
mod tests {
    use ulo_core::SettingsError;

    use super::*;

    #[test]
    fn app_info_reports_version_and_schema() {
        let storage = Storage::open_in_memory().expect("open storage");
        let info = build_app_info(&storage, true).expect("app info");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.schema_version, ulo_storage::LATEST_SCHEMA_VERSION);
        assert_eq!(info.platform, Platform::current());
        assert!(info.capture_supported);
    }

    #[test]
    fn a_rejected_setting_is_reported_as_invalid_input_with_its_field() {
        let storage = Storage::open_in_memory().expect("open storage");
        let patch = SettingsPatch {
            snap_distance_px: Some(0),
            ..Default::default()
        };
        let err = storage
            .settings()
            .update(&patch)
            .map_err(storage_error)
            .expect_err("out of range");
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(err.message, "snapDistancePx must be between 1 and 64");
    }

    #[test]
    fn other_storage_failures_get_a_fixed_message() {
        // The detail of a database error can quote stored values, so it must
        // not reach the frontend.
        let err = storage_error(StorageError::AcceleratorTaken {
            action: "secret detail".into(),
        });
        assert_eq!(err.code, ErrorCode::Storage);
        assert_eq!(err.message, "Could not access the settings database.");

        let err = storage_error(StorageError::InvalidSettings(SettingsError::OutOfRange {
            field: "x",
            min: 1,
            max: 2,
        }));
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

/// Turns recording on while the shortcut editor waits for keys, and off when
/// it closes. A combination the app has registered never reaches the
/// window: the system hands it to the app instead. So while recording, such
/// a press is sent to the editor as the `shortcuts:recorded` event and its
/// action does not run. Recording ends by itself after a short time, so a
/// window that hangs cannot keep the emergency shortcut switched off.
#[tauri::command]
pub fn shortcuts_set_recording(actions: State<'_, ActionQueue>, active: bool) -> CommandResult<()> {
    guarded(|| {
        actions.send(Job::Recording(active));
        Ok(())
    })
}
