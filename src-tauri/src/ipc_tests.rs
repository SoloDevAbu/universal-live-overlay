//! The commands as the frontend calls them: by name, with JSON arguments,
//! through Tauri's own dispatch, on a runtime without windows. This is what
//! catches a command that was renamed, lost an argument or was never
//! registered, which no unit test of the functions behind it can.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Listener, WebviewWindow, WebviewWindowBuilder};
use ulo_core::engine::fake::FakeBackend;
use ulo_core::engine::{CaptureBackend, EventSink, UnavailableBackend};
use ulo_core::ipc::OVERLAYS_CHANGED_EVENT;

struct TestApp {
    // Kept alive for the test: dropping it tears the commands' state down.
    _app: App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
    /// Payloads of the "overlays changed" event, in order.
    announced: Receiver<Value>,
    directory: std::path::PathBuf,
}

impl TestApp {
    /// The app on the fake backend with its made-up sources, on every system.
    fn start(name: &str) -> Self {
        Self::start_on(name, FakeBackend::with_sample_sources)
    }

    fn start_on<B: CaptureBackend + 'static>(
        name: &str,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let directory =
            std::env::temp_dir().join(format!("ulo-ipc-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create temp dir");
        Self::start_in(directory, create_backend)
    }

    /// The app on a data directory that may hold data from an earlier run.
    fn start_in<B: CaptureBackend + 'static>(
        directory: std::path::PathBuf,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let app = crate::with_commands(mock_builder())
            .build(crate::context())
            .expect("build app");
        crate::install(&app, Some(directory.join("app.db")), create_backend)
            .expect("install state");
        let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("create webview");
        let (sender, announced) = channel();
        app.listen(OVERLAYS_CHANGED_EVENT, move |event| {
            let payload = serde_json::from_str(event.payload()).expect("event payload is JSON");
            let _ = sender.send(payload);
        });
        Self {
            _app: app,
            webview,
            announced,
            directory,
        }
    }

    /// Ends the app and starts it again on the same data.
    fn restart<B: CaptureBackend + 'static>(
        mut self,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let directory = std::mem::take(&mut self.directory);
        drop(self);
        Self::start_in(directory, create_backend)
    }

    /// Calls a command the way `invoke(cmd, args)` does.
    fn invoke(&self, cmd: &str, args: Value) -> Result<Value, Value> {
        let request = InvokeRequest {
            cmd: cmd.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: if cfg!(windows) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .expect("url"),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        };
        get_ipc_response(&self.webview, request)
            .map(|body| body.deserialize::<Value>().expect("response is JSON"))
    }

    fn ok(&self, cmd: &str, args: Value) -> Value {
        self.invoke(cmd, args)
            .unwrap_or_else(|error| panic!("{cmd} failed: {error}"))
    }

    /// Payloads of `event` from now on, in order.
    fn listen(&self, event: &str) -> Receiver<Value> {
        let (sender, received) = channel();
        self._app.listen(event, move |event| {
            let payload = serde_json::from_str(event.payload()).expect("event payload is JSON");
            let _ = sender.send(payload);
        });
        received
    }

    fn next_announcement(&self) -> Value {
        self.announced
            .recv_timeout(Duration::from_secs(10))
            .expect("the overlays were announced")
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        // Empty after a restart, which keeps the data.
        if !self.directory.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

#[test]
fn the_commands_of_earlier_phases_still_answer() {
    let app = TestApp::start("earlier");
    assert_eq!(
        app.ok("app_info", json!({}))["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(app.ok("storage_status", json!({}))["health"], "ok");
    assert_eq!(app.ok("settings_get", json!({}))["appearance"], "system");
}

#[test]
fn capture_status_has_the_shape_the_frontend_expects() {
    let app = TestApp::start("status");
    assert_eq!(
        app.ok("capture_status", json!({})),
        json!({
            "capabilities": {
                "captureSupported": true,
                "canHideCursor": true,
                "canExcludeFromCapture": true,
                "needsPermission": false,
            },
            "permission": "granted",
        })
    );
    assert_eq!(app.ok("capture_request_permission", json!({})), "granted");
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));
}

#[test]
fn commands_reject_what_they_cannot_use_with_a_stable_code() {
    let app = TestApp::start("errors");
    let error = app
        .invoke("overlay_close", json!({ "id": 12345 }))
        .expect_err("unknown overlay");
    assert_eq!(error["code"], "notFound");
    assert!(error["message"].is_string());

    let error = app
        .invoke(
            "overlay_update",
            json!({ "id": 12345, "patch": { "visible": false } }),
        )
        .expect_err("unknown overlay");
    assert_eq!(error["code"], "notFound");

    // Arguments that do not have the declared shape never reach the engine.
    assert!(
        app.invoke("overlay_update", json!({ "id": 1, "patch": { "nope": 1 } }))
            .is_err()
    );
    assert!(
        app.invoke("overlay_create", json!({ "request": {} }))
            .is_err()
    );
    assert!(app.invoke("overlay_close", json!({})).is_err());
}

/// Privacy mode hides the overlays marked sensitive, tells the frontend,
/// and brings them back.
#[test]
fn privacy_mode_hides_sensitive_overlays_and_says_so() {
    let app = TestApp::start("privacy");
    assert_eq!(app.ok("privacy_mode_get", json!({})), json!(false));
    let request = json!({ "request": {
        "target": { "kind": "window", "id": 101 },
        "sensitive": true,
        "style": { "cornerRadius": 12, "shadow": true },
        "view": { "fit": "cover", "zoomPercent": 200 },
    } });
    let created = app.ok("overlay_create", request);
    let id = created["id"].clone();
    assert_eq!(created["config"]["sensitive"], true);
    assert_eq!(created["config"]["style"]["cornerRadius"], 12);
    assert_eq!(created["config"]["view"]["zoomPercent"], 200);
    assert_eq!(created["hiddenByPrivacyMode"], false);
    app.next_announcement();

    assert_eq!(
        app.ok("privacy_mode_set", json!({ "on": true })),
        json!(true)
    );
    let announced = app.next_announcement();
    assert_eq!(announced[0]["id"], id);
    assert_eq!(announced[0]["hiddenByPrivacyMode"], true);
    assert_eq!(announced[0]["config"]["visible"], true);
    // Switching it on again changes nothing and announces nothing.
    assert_eq!(
        app.ok("privacy_mode_set", json!({ "on": true })),
        json!(true)
    );
    assert!(app.announced.try_recv().is_err());

    assert_eq!(
        app.ok("privacy_mode_set", json!({ "on": false })),
        json!(false)
    );
    assert_eq!(app.next_announcement()[0]["hiddenByPrivacyMode"], false);
    assert_eq!(app.ok("privacy_mode_get", json!({})), json!(false));

    // Nothing is off screen, so nothing moves.
    assert_eq!(app.ok("overlays_bring_on_screen", json!({})), json!(false));

    // Values outside their range never reach an overlay.
    let error = app
        .invoke(
            "overlay_update",
            json!({ "id": id, "patch": { "view": { "zoomPercent": 5000 } } }),
        )
        .expect_err("zoom out of range");
    assert_eq!(error["code"], "invalidInput");
}

/// A system without capture, which until Phases 4W and 4M is also what
/// Windows and macOS builds run on: everything is refused cleanly.
#[test]
fn without_a_backend_overlays_are_refused_cleanly() {
    let app = TestApp::start_on("unavailable", |_| UnavailableBackend);
    assert_eq!(
        app.ok("capture_status", json!({}))["capabilities"]["captureSupported"],
        false
    );
    let request = json!({ "request": { "target": { "kind": "monitor", "id": 1 } } });
    let error = app
        .invoke("overlay_create", request)
        .expect_err("no backend");
    assert_eq!(error["code"], "unsupported");
    assert_eq!(
        app.invoke("sources_list", json!({}))
            .expect_err("no backend")["code"],
        "unsupported"
    );
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));
    assert!(app.announced.try_recv().is_err());
}

/// The app as it is really assembled for this system starts and answers.
#[test]
fn the_platforms_own_backend_can_be_installed() {
    let app = TestApp::start_on("platform", crate::platform::create_backend);
    assert!(app.ok("capture_status", json!({}))["capabilities"]["captureSupported"].is_boolean());
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));
}

/// The whole path on the fake backend: list, create, update, settings, close.
#[test]
fn an_overlay_can_be_created_changed_and_closed_through_ipc() {
    let app = TestApp::start("flow");
    let sources = app.ok("sources_list", json!({}));
    let window = &sources["windows"][0];
    assert!(window["title"].is_string());
    let target = json!({ "kind": "window", "id": window["id"] });

    let created = app.ok(
        "overlay_create",
        json!({ "request": { "target": target, "crop": { "x": 0, "y": 0, "width": 640, "height": 360 } } }),
    );
    let id = created["id"].clone();
    assert_eq!(created["state"], "live");
    assert_eq!(created["config"]["source"]["target"], target);
    assert_eq!(created["config"]["crop"]["width"], 640);
    assert_eq!(created["config"]["refreshRate"], "fps30");
    assert_eq!(created["sourceSize"]["width"], window["bounds"]["width"]);
    assert_eq!(app.next_announcement(), json!([created]));
    assert_eq!(app.ok("overlay_list", json!({})), json!([created]));

    let updated = app.ok(
        "overlay_update",
        json!({ "id": id, "patch": { "frozen": true, "opacityPercent": 50, "crop": null } }),
    );
    assert_eq!(updated["state"], "frozen");
    assert_eq!(updated["frozen"], true);
    assert_eq!(updated["config"]["opacityPercent"], 50);
    assert_eq!(updated["config"]["crop"], Value::Null);
    assert_eq!(app.next_announcement(), json!([updated]));

    let error = app
        .invoke(
            "overlay_update",
            json!({ "id": id, "patch": { "opacityPercent": 1 } }),
        )
        .expect_err("out of range");
    assert_eq!(error["code"], "invalidInput");
    assert!(
        app.announced.try_recv().is_err(),
        "a failed change is not announced"
    );

    // New settings are the defaults of the next overlay.
    app.ok(
        "settings_update",
        json!({ "patch": { "defaultRefreshRate": "fps60" } }),
    );
    let second = app.ok("overlay_create", json!({ "request": { "target": target } }));
    assert_eq!(second["config"]["refreshRate"], "fps60");
    assert_eq!(app.next_announcement().as_array().map(Vec::len), Some(2));
    app.ok("settings_reset", json!({}));

    assert_eq!(app.ok("overlay_close", json!({ "id": id })), Value::Null);
    assert_eq!(app.next_announcement(), json!([second]));
    assert_eq!(
        app.invoke("overlay_close", json!({ "id": id }))
            .expect_err("already closed")["code"],
        "notFound"
    );
}

// Phase 7: shortcuts, emergency recovery and the startup entry.

fn shortcut<'a>(list: &'a Value, action: &str) -> &'a Value {
    list.as_array()
        .expect("a list of shortcuts")
        .iter()
        .find(|info| info["action"] == action)
        .unwrap_or_else(|| panic!("{action} is listed"))
}

#[test]
fn the_shortcuts_have_the_shape_the_frontend_expects() {
    let app = TestApp::start("shortcuts-shape");
    let list = app.ok("shortcuts_list", json!({}));
    assert_eq!(
        list,
        json!([
            {
                "action": "emergency",
                "accelerator": "Ctrl+Alt+Shift+Backspace",
                "defaultAccelerator": "Ctrl+Alt+Shift+Backspace",
                "status": "active",
            },
            {
                "action": "toggleAll",
                "accelerator": "Ctrl+Alt+Shift+H",
                "defaultAccelerator": "Ctrl+Alt+Shift+H",
                "status": "active",
            },
            {
                "action": "newCapture",
                "accelerator": "Ctrl+Alt+Shift+N",
                "defaultAccelerator": "Ctrl+Alt+Shift+N",
                "status": "active",
            },
            {
                "action": "toggleClickThrough",
                "accelerator": "Ctrl+Alt+Shift+T",
                "defaultAccelerator": "Ctrl+Alt+Shift+T",
                "status": "active",
            },
            {
                "action": "toggleFreeze",
                "accelerator": "Ctrl+Alt+Shift+F",
                "defaultAccelerator": "Ctrl+Alt+Shift+F",
                "status": "active",
            },
        ])
    );
}

#[test]
fn a_shortcut_can_be_changed_taken_over_turned_off_and_reset_through_ipc() {
    use crate::shortcuts::testing::FakeHotkeys;
    use tauri::Manager;

    let app = TestApp::start("shortcuts-change");
    let changes = app.listen(ulo_core::shortcuts::SHORTCUTS_CHANGED_EVENT);
    let hotkeys = app._app.state::<FakeHotkeys>().inner().clone();

    // Any spelling is accepted and answered in the canonical one.
    let list = app.ok(
        "shortcut_set",
        json!({ "action": "toggleAll", "accelerator": "shift+ctrl+f9" }),
    );
    assert_eq!(shortcut(&list, "toggleAll")["accelerator"], "Ctrl+Shift+F9");
    assert_eq!(
        changes
            .recv_timeout(Duration::from_secs(10))
            .expect("event"),
        list
    );
    assert!(hotkeys.registered().contains(&"Ctrl+Shift+F9".to_owned()));

    let error = app
        .invoke(
            "shortcut_set",
            json!({ "action": "newCapture", "accelerator": "Ctrl+Shift+F9" }),
        )
        .expect_err("taken");
    assert_eq!(error["code"], "shortcutTaken");
    let list = app.ok(
        "shortcut_set",
        json!({ "action": "newCapture", "accelerator": "Ctrl+Shift+F9", "takeOver": true }),
    );
    assert_eq!(shortcut(&list, "toggleAll")["accelerator"], Value::Null);
    assert_eq!(shortcut(&list, "toggleAll")["status"], "off");

    let list = app.ok(
        "shortcut_set",
        json!({ "action": "toggleFreeze", "accelerator": null }),
    );
    assert_eq!(shortcut(&list, "toggleFreeze")["status"], "off");

    hotkeys.refuse("Ctrl+Alt+Delete");
    let error = app
        .invoke(
            "shortcut_set",
            json!({ "action": "toggleFreeze", "accelerator": "Ctrl+Alt+Delete" }),
        )
        .expect_err("refused by the system");
    assert_eq!(error["code"], "shortcutUnavailable");

    let list = app.ok("shortcut_reset", json!({ "action": "toggleFreeze" }));
    assert_eq!(
        shortcut(&list, "toggleFreeze")["accelerator"],
        "Ctrl+Alt+Shift+F"
    );
    let list = app.ok("shortcuts_reset_all", json!({}));
    for info in list.as_array().expect("list") {
        assert_eq!(info["accelerator"], info["defaultAccelerator"]);
        assert_eq!(info["status"], "active");
    }
}

#[test]
fn shortcut_commands_reject_what_they_cannot_use() {
    let app = TestApp::start("shortcuts-errors");
    let set = |action: &str, accelerator: Value| {
        app.invoke(
            "shortcut_set",
            json!({ "action": action, "accelerator": accelerator, "takeOver": true }),
        )
        .expect_err("rejected")
    };
    assert_eq!(set("noSuchAction", json!("F9"))["code"], "invalidInput");
    assert_eq!(set("toggleAll", json!("Shift+H"))["code"], "invalidInput");
    assert_eq!(
        set("toggleAll", json!("Ctrl+Escape"))["code"],
        "invalidInput"
    );
    assert_eq!(set("emergency", Value::Null)["code"], "invalidInput");
    assert_eq!(
        set("toggleAll", json!("Ctrl+Alt+Shift+Backspace"))["code"],
        "shortcutTaken"
    );
    assert_eq!(set("overlay:7:toggle", json!("Alt+7"))["code"], "notFound");
    let error = app
        .invoke("shortcut_reset", json!({ "action": "overlay:7:toggle" }))
        .expect_err("unknown overlay");
    assert_eq!(error["code"], "notFound");
    assert_eq!(
        app.ok("shortcuts_list", json!({})).as_array().map(Vec::len),
        Some(5),
        "nothing was changed"
    );
}

#[test]
fn an_overlay_shortcut_lives_as_long_as_its_overlay() {
    let app = TestApp::start("shortcuts-overlay");
    let changes = app.listen(ulo_core::shortcuts::SHORTCUTS_CHANGED_EVENT);
    let overlay = app.ok(
        "overlay_create",
        json!({ "request": { "target": { "kind": "window", "id": 101 } } }),
    );
    let id = overlay["id"].as_u64().expect("id");
    let action = format!("overlay:{id}:toggle");

    let list = app.ok(
        "shortcut_set",
        json!({ "action": action, "accelerator": "Alt+1" }),
    );
    assert_eq!(shortcut(&list, &action)["accelerator"], "Alt+1");
    assert_eq!(shortcut(&list, &action)["defaultAccelerator"], Value::Null);
    changes.recv_timeout(Duration::from_secs(10)).expect("set");

    app.ok("overlay_close", json!({ "id": id }));
    let list = changes
        .recv_timeout(Duration::from_secs(10))
        .expect("the shortcut is dropped when its overlay closes");
    assert_eq!(list.as_array().map(Vec::len), Some(5));
}

#[test]
fn emergency_recovery_through_ipc_hides_everything_and_ends_click_through() {
    let app = TestApp::start("emergency");
    for target in [101, 103] {
        app.ok(
            "overlay_create",
            json!({ "request": {
                "target": { "kind": "window", "id": target },
                "clickThrough": true,
            } }),
        );
        app.next_announcement();
    }
    app.ok("overlays_emergency_recover", json!({}));
    let overlays = app.next_announcement();
    let overlays = overlays.as_array().expect("overlays");
    assert_eq!(overlays.len(), 2);
    for overlay in overlays {
        assert_eq!(overlay["config"]["visible"], false);
        assert_eq!(overlay["config"]["clickThrough"], false);
        assert_eq!(overlay["state"], "hidden");
    }
}

#[test]
fn the_startup_setting_changes_the_systems_entry_or_is_not_saved() {
    use std::sync::atomic::Ordering;

    use crate::startup::testing::FakeAutoLaunch;
    use tauri::Manager;

    let app = TestApp::start("startup");
    let entry = app._app.state::<FakeAutoLaunch>().inner().clone();
    let enabled = || entry.enabled.load(Ordering::SeqCst);
    assert!(!enabled());

    let settings = app.ok(
        "settings_update",
        json!({ "patch": { "launchAtStartup": true } }),
    );
    assert_eq!(settings["launchAtStartup"], true);
    assert!(enabled());

    // Another setting leaves the entry alone.
    entry.fail.store(true, Ordering::SeqCst);
    app.ok(
        "settings_update",
        json!({ "patch": { "startMinimized": true } }),
    );
    assert!(enabled());

    // The system refuses: the command fails and nothing of it is saved.
    let error = app
        .invoke(
            "settings_update",
            json!({ "patch": { "launchAtStartup": false, "closeToTray": false } }),
        )
        .expect_err("refused");
    assert_eq!(error["code"], "internal");
    let error = app
        .invoke("settings_reset", json!({}))
        .expect_err("refused");
    assert_eq!(error["code"], "internal");
    let settings = app.ok("settings_get", json!({}));
    assert_eq!(settings["launchAtStartup"], true);
    assert_eq!(settings["closeToTray"], true);
    assert_eq!(settings["startMinimized"], true);
    assert!(enabled());

    entry.fail.store(false, Ordering::SeqCst);
    let settings = app.ok("settings_reset", json!({}));
    assert_eq!(settings["launchAtStartup"], false);
    assert!(!enabled());
}

#[test]
fn a_rejected_setting_leaves_the_startup_entry_alone() {
    use std::sync::atomic::Ordering;

    use crate::startup::testing::FakeAutoLaunch;
    use tauri::Manager;

    let app = TestApp::start("startup-rejected");
    let entry = app._app.state::<FakeAutoLaunch>().inner().clone();
    let error = app
        .invoke(
            "settings_update",
            json!({ "patch": { "launchAtStartup": true, "snapDistancePx": 0 } }),
        )
        .expect_err("out of range");
    assert_eq!(error["code"], "invalidInput");
    assert!(!entry.enabled.load(Ordering::SeqCst));
    assert_eq!(app.ok("settings_get", json!({}))["launchAtStartup"], false);
}

#[test]
fn recording_can_be_switched_through_ipc() {
    let app = TestApp::start("recording");
    assert_eq!(
        app.ok("shortcuts_set_recording", json!({ "active": true })),
        Value::Null
    );
    assert_eq!(
        app.ok("shortcuts_set_recording", json!({ "active": false })),
        Value::Null
    );
}

// Phase 8: saved layouts and lost sources.

/// Two overlays, one of them with a shortcut of its own, saved as "Work".
fn save_work(app: &TestApp) -> (Vec<Value>, Value) {
    let video = json!({ "request": {
        "target": { "kind": "window", "id": 101 },
        "name": "Video",
        "crop": { "x": 10, "y": 20, "width": 300, "height": 200 },
    } });
    let monitor = json!({ "request": {
        "target": { "kind": "monitor", "id": 2 },
        "name": "Second screen",
        "sensitive": true,
    } });
    let ids: Vec<Value> = [video, monitor]
        .into_iter()
        .map(|request| app.ok("overlay_create", request)["id"].clone())
        .collect();
    app.ok(
        "shortcut_set",
        json!({ "action": format!("overlay:{}:toggle", ids[0]), "accelerator": "Alt+1" }),
    );
    let layout = app.ok("layout_save", json!({ "name": " Work ", "overlays": ids }));
    (ids, layout)
}

/// The accelerator of the overlay with this id.
fn accelerator_of(app: &TestApp, id: &Value) -> Value {
    let list = app.ok("shortcuts_list", json!({}));
    shortcut(&list, &format!("overlay:{id}:toggle"))["accelerator"].clone()
}

#[test]
fn a_layout_is_saved_listed_and_described() {
    let app = TestApp::start("layout-save");
    let changes = app.listen(ulo_core::ipc::LAYOUTS_CHANGED_EVENT);
    assert_eq!(app.ok("layouts_list", json!({})), json!([]));
    let (_, layout) = save_work(&app);
    assert_eq!(layout["name"], "Work");
    assert_eq!(layout["overlayCount"], 2);
    assert!(layout["createdAt"].is_i64() && layout["lastUsedAt"].is_i64());
    let list = json!([layout]);
    assert_eq!(app.ok("layouts_list", json!({})), list);
    assert_eq!(changes.recv_timeout(Duration::from_secs(10)), Ok(list));

    let details = app.ok("layout_details", json!({ "id": layout["id"] }));
    assert_eq!(details["layout"], layout);
    assert_eq!(details["unreadableItems"], 0);
    let video = &details["items"][0];
    assert_eq!(video["name"], "Video");
    assert_eq!(video["source"]["label"], "Sample video");
    assert_eq!(
        video["source"]["target"],
        json!({ "kind": "window", "id": 0 })
    );
    assert_eq!(video["crop"]["width"], 300);
    assert_eq!(video["shortcut"], "Alt+1");
    assert_eq!(details["items"][1]["sensitive"], true);
    assert_eq!(details["items"][1]["shortcut"], Value::Null);
}

#[test]
fn restoring_replaces_what_is_open_and_brings_the_shortcut_back() {
    let app = TestApp::start("layout-restore");
    let (old, layout) = save_work(&app);
    let restored = app.ok("layout_restore", json!({ "id": layout["id"] }));
    assert_eq!(
        restored,
        json!({ "connected": 2, "waiting": 0, "failed": 0, "shortcutsLost": 0 })
    );
    let open = app.ok("overlay_list", json!({}));
    let open = open.as_array().expect("a list");
    assert_eq!(open.len(), 2);
    assert!(open.iter().all(|overlay| !old.contains(&overlay["id"])));
    assert_eq!(open[0]["config"]["name"], "Video");
    assert_eq!(open[0]["config"]["crop"]["width"], 300);
    assert_eq!(open[0]["state"], "live");
    assert_eq!(accelerator_of(&app, &open[0]["id"]), "Alt+1");

    // Beside what is open, the combination already has its use.
    let again = json!({ "id": layout["id"], "keepOpen": true });
    assert_eq!(
        app.ok("layout_restore", again),
        json!({ "connected": 2, "waiting": 0, "failed": 0, "shortcutsLost": 1 })
    );
    let all = app.ok("overlay_list", json!({}));
    assert_eq!(all.as_array().map(Vec::len), Some(4));
    assert_eq!(accelerator_of(&app, &open[0]["id"]), "Alt+1");
}

#[test]
fn a_layout_can_be_changed_ordered_and_deleted() {
    let app = TestApp::start("layout-edit");
    let (ids, work) = save_work(&app);
    let play = app.ok(
        "layout_save",
        json!({ "name": "Play", "overlays": [ids[1]] }),
    );

    let renamed = app.ok(
        "layout_rename",
        json!({ "id": play["id"], "name": "Games" }),
    );
    assert_eq!(renamed["name"], "Games");
    let order = json!({ "ids": [play["id"], work["id"]] });
    let list = app.ok("layouts_reorder", order);
    assert_eq!(list[0]["name"], "Games");
    assert_eq!(list[1]["name"], "Work");

    let updated = app.ok(
        "layout_update",
        json!({ "id": play["id"], "overlays": ids }),
    );
    assert_eq!(updated["overlayCount"], 2);
    let details = app.ok("layout_details", json!({ "id": play["id"] }));
    let item = json!({ "id": play["id"], "item": details["items"][0]["id"] });
    let left = app.ok("layout_item_remove", item.clone());
    assert_eq!(left["layout"]["overlayCount"], 1);
    assert_eq!(left["items"][0]["name"], "Second screen");
    let error = app.invoke("layout_item_remove", item).expect_err("gone");
    assert_eq!(error["code"], "layoutNotFound");

    app.ok("layout_delete", json!({ "id": play["id"] }));
    let list = app.ok("layouts_list", json!({}));
    assert_eq!(list.as_array().map(Vec::len), Some(1));
}

#[test]
fn layout_commands_reject_what_they_cannot_use() {
    let app = TestApp::start("layout-errors");
    let (ids, work) = save_work(&app);
    let missing = json!({ "id": 99, "name": "x", "overlays": ids, "item": 1 });
    for command in [
        "layout_update",
        "layout_rename",
        "layout_delete",
        "layout_details",
        "layout_item_remove",
        "layout_restore",
    ] {
        let error = app.invoke(command, missing.clone()).expect_err(command);
        assert_eq!(error["code"], "layoutNotFound", "{command}");
    }
    let cases = [
        (json!({ "name": "", "overlays": ids }), "invalidInput"),
        (json!({ "name": "New", "overlays": [] }), "invalidInput"),
        (json!({ "name": "New", "overlays": [77] }), "notFound"),
        (
            json!({ "name": "WORK", "overlays": ids }),
            "layoutNameTaken",
        ),
    ];
    for (arguments, code) in cases {
        let error = app.invoke("layout_save", arguments).expect_err(code);
        assert_eq!(error["code"], code);
    }
    let error = app
        .invoke("layouts_reorder", json!({ "ids": [] }))
        .expect_err("a layout is missing");
    assert_eq!(error["code"], "invalidInput");
    assert_eq!(app.ok("layouts_list", json!({})), json!([work]));
    assert_eq!(app.next_announcement().as_array().map(Vec::len), Some(1));
}

#[test]
fn the_last_layout_opens_with_the_app_when_the_user_wants_it() {
    let app = TestApp::start("layout-startup");
    app.ok(
        "settings_update",
        json!({ "patch": { "restoreLastLayout": true } }),
    );
    let (ids, _) = save_work(&app);
    app.ok(
        "layout_save",
        json!({ "name": "Other", "overlays": [ids[1]] }),
    );
    let work = app.ok("layouts_list", json!({}))[0]["id"].clone();
    // Both were used within one second. The later one counts.
    app.ok("layout_restore", json!({ "id": work }));

    // One of its windows is not open at the next start.
    let app = app.restart(|events| {
        let backend = FakeBackend::with_events(events);
        let mut sources = ulo_core::engine::fake::sample_sources();
        sources.windows.clear();
        backend.handle().set_sources(sources);
        backend
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let open = loop {
        let open = app.ok("overlay_list", json!({}));
        if open.as_array().is_some_and(|list| !list.is_empty()) {
            break open;
        }
        assert!(std::time::Instant::now() < deadline, "nothing was opened");
        std::thread::sleep(Duration::from_millis(10));
    };
    let find = |name: &str| {
        open.as_array()
            .expect("a list")
            .iter()
            .find(|overlay| overlay["config"]["name"] == name)
            .unwrap_or_else(|| panic!("{name} is open"))
    };
    assert_eq!(find("Second screen")["state"], "live");
    assert_eq!(find("Video")["state"], "sourceLost");
    assert_eq!(find("Video")["lostReason"], "notRestored");
}

#[test]
fn a_lost_overlay_is_reconnected_by_itself_or_by_the_user() {
    let mut fake = None;
    let app = TestApp::start_on("reconnect", |events| {
        let backend = FakeBackend::with_sample_sources(events);
        fake = Some(backend.handle());
        backend
    });
    let fake = fake.expect("backend was created");
    let request = json!({ "request": { "target": { "kind": "window", "id": 101 } } });
    let id = app.ok("overlay_create", request)["id"].clone();
    app.next_announcement();

    let close = |id| {
        let mut sources = ulo_core::engine::fake::sample_sources();
        sources.windows.remove(0);
        fake.set_sources(sources);
        let target = ulo_core::engine::CaptureTarget::window(id);
        let session = fake.session_for(target).expect("session").id;
        fake.end_session(session, ulo_core::engine::SessionEndReason::SourceClosed);
        assert_eq!(app.next_announcement()[0]["state"], "sourceLost");
    };
    let open = |id, title: &str| {
        let mut sources = ulo_core::engine::fake::sample_sources();
        sources.windows[0].id = id;
        sources.windows[0].title = title.into();
        fake.set_sources(sources);
    };

    close(101);
    open(201, "Sample video");
    let back = app.next_announcement();
    assert_eq!(back[0]["state"], "live");
    assert_eq!(back[0]["config"]["source"]["target"]["id"], 201);

    close(201);
    open(301, "Sample video, part 2");
    let error = app
        .invoke("overlay_reconnect", json!({ "id": id }))
        .expect_err("it is not certain");
    assert_eq!(error["code"], "sourceUnavailable");
    let candidates = app.ok("overlay_recovery_candidates", json!({ "id": id }));
    assert_eq!(
        candidates[0],
        json!({
            "target": { "kind": "window", "id": 301 },
            "label": "Sample video, part 2",
            "appName": "Player",
            "likeness": "similar",
        })
    );
    let target = candidates[0]["target"].clone();
    let back = app.ok("overlay_reconnect", json!({ "id": id, "target": target }));
    assert_eq!(back["state"], "live");
}
