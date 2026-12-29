//! The commands as the frontend calls them: by name, with JSON arguments,
//! through Tauri's own dispatch, on a runtime without windows. This is what
//! catches a command that was renamed, lost an argument or was never
//! registered, which no unit test of the functions behind it can.

mod agents;

use std::ffi::{OsStr, OsString};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder};
use tauri::webview::InvokeRequest;
use tauri::{App, Listener, Manager, WebviewWindow, WebviewWindowBuilder};
use ulo_core::engine::fake::{FakeBackend, FakeCall};
use ulo_core::engine::{
    BackendCapabilities, BackendError, CaptureBackend, EventSink, PermissionState,
    UnavailableBackend,
};
use ulo_core::ipc::OVERLAYS_CHANGED_EVENT;
use ulo_storage::Fact;

use crate::layouts::{LayoutService, restore_last_in_background};
use crate::licensing::testing::TestSeller;
use crate::state::AppState;
use crate::updates::testing::FakeUpdates;

/// Long enough for a test to answer.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(20);

/// What the app asked of the system around it.
#[derive(Clone, Default)]
pub struct Outside(Arc<Mutex<OutsideCalls>>);

#[derive(Default)]
struct OutsideCalls {
    opened: Vec<OsString>,
    refuse_to_open: bool,
    restarts: usize,
}

impl Outside {
    fn calls(&self) -> MutexGuard<'_, OutsideCalls> {
        self.0.lock().expect("outside")
    }

    pub fn open(&self, what: &OsStr) -> bool {
        let mut calls = self.calls();
        if calls.refuse_to_open {
            return false;
        }
        calls.opened.push(what.to_owned());
        true
    }

    pub fn restart(&self) {
        self.calls().restarts += 1;
    }
}

struct TestApp {
    // Kept alive for the test: dropping it tears the commands' state down.
    _app: App<MockRuntime>,
    webview: WebviewWindow<MockRuntime>,
    /// Payloads of the "overlays changed" event, in order.
    announced: Receiver<Value>,
    directory: std::path::PathBuf,
    /// Whether this start followed on something the user did in the app.
    was_asked_for: bool,
}

impl TestApp {
    /// The app on the fake backend with its made-up sources, on every system.
    fn start(name: &str) -> Self {
        Self::start_on(name, FakeBackend::with_sample_sources)
    }

    /// The app with a Pro license, so that a test can reach everything.
    fn start_on<B: CaptureBackend + 'static>(
        name: &str,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let app = Self::start_free_on(name, create_backend);
        app.ok("license_activate", json!({ "key": app.license_key() }));
        app
    }

    /// The app as a new user has it, without a license.
    fn start_free(name: &str) -> Self {
        Self::start_free_on(name, FakeBackend::with_sample_sources)
    }

    fn start_free_on<B: CaptureBackend + 'static>(
        name: &str,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let directory =
            std::env::temp_dir().join(format!("ulo-ipc-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create temp dir");
        let (seller, updates) = (TestSeller::new(), FakeUpdates::default());
        Self::start_in(directory, seller, updates, create_backend)
    }

    /// The app on a data directory that may hold data from an earlier run.
    /// It accepts the license keys of `seller`.
    fn start_in<B: CaptureBackend + 'static>(
        directory: std::path::PathBuf,
        seller: TestSeller,
        updates: FakeUpdates,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let app = crate::with_commands(mock_builder())
            .build(crate::context())
            .expect("build app");
        let started = crate::install(
            &app,
            Some(directory.join("app.db")),
            create_backend,
            seller,
            updates,
        )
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
            was_asked_for: started.was_asked_for,
        }
    }

    /// Ends the app and starts it again on the same data.
    fn restart<B: CaptureBackend + 'static>(
        mut self,
        create_backend: impl FnOnce(EventSink) -> B,
    ) -> Self {
        let directory = std::mem::take(&mut self.directory);
        let (seller, updates) = (self.seller(), self.updates());
        drop(self);
        Self::start_in(directory, seller, updates, create_backend)
    }

    /// A key this app accepts.
    fn license_key(&self) -> String {
        self.seller().key(0xABCD)
    }

    fn seller(&self) -> TestSeller {
        self._app.state::<TestSeller>().inner().clone()
    }

    fn updates(&self) -> FakeUpdates {
        self._app.state::<FakeUpdates>().inner().clone()
    }

    fn outside(&self) -> Outside {
        self._app.state::<Outside>().inner().clone()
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
                "canForwardInput": true,
                "inputNeedsPermission": false,
            },
            "permission": "granted",
            "inputPermission": "granted",
        })
    );
    assert_eq!(app.ok("input_request_permission", json!({})), "granted");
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
    let mut fake = None;
    let app = TestApp::start_on("privacy", |events| {
        let backend = FakeBackend::with_sample_sources(events);
        fake = Some(backend.handle());
        backend
    });
    let fake = fake.expect("backend was created");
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

    // The mode is on, but the window did not follow, not even when it was
    // asked twice: the user has to know.
    for _ in 0..2 {
        let refusal = BackendError::Failed("busy".into());
        fake.fail_next(FakeCall::Apply, refusal);
    }
    let error = app
        .invoke("privacy_mode_set", json!({ "on": true }))
        .expect_err("it is still on the screen");
    assert_eq!(error["code"], "internal");
    assert_eq!(app.next_announcement()[0]["hiddenByPrivacyMode"], false);
    assert_eq!(app.ok("privacy_mode_get", json!({})), json!(true));
    app.ok("privacy_mode_set", json!({ "on": true }));
    assert_eq!(app.next_announcement()[0]["hiddenByPrivacyMode"], true);
    app.ok("privacy_mode_set", json!({ "on": false }));
    app.next_announcement();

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

/// Interactive mode over the wire: off for a new overlay, on when asked, and
/// taken back by emergency recovery.
#[test]
fn interactive_mode_is_switched_through_ipc() {
    let app = TestApp::start("interactive");
    let request = json!({ "request": { "target": { "kind": "window", "id": 101 } } });
    let created = app.ok("overlay_create", request);
    let id = created["id"].clone();
    assert_eq!(created["interactive"], false);
    assert_eq!(created["inputRefused"], json!(null));
    app.next_announcement();

    let on = json!({ "id": id, "patch": { "interactive": true } });
    assert_eq!(app.ok("overlay_update", on)["interactive"], true);
    assert_eq!(app.next_announcement()[0]["interactive"], true);
    app.ok("overlays_emergency_recover", json!({}));
    let safe = app.next_announcement();
    assert_eq!(safe[0]["interactive"], false);
    assert_eq!(safe[0]["config"]["visible"], false);

    // It is not something a new overlay can be asked to start with.
    let request = json!({ "request": {
        "target": { "kind": "window", "id": 101 },
        "interactive": true,
    } });
    assert!(app.invoke("overlay_create", request).is_err());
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
fn a_layout_that_brought_the_app_down_stays_closed_at_the_next_start() {
    let app = TestApp::start("layout-crash");
    app.ok(
        "settings_update",
        json!({ "patch": { "restoreLastLayout": true } }),
    );
    let saved = save_work(&app).1["id"].clone();
    let opening = |app: &TestApp| {
        let state = app._app.state::<AppState>();
        let storage = state.storage();
        storage.facts().get(Fact::OpeningLastLayout).expect("read")
    };
    let open = |app: &TestApp| {
        let open = app.ok("overlay_list", json!({}));
        open.as_array().map_or(0, Vec::len)
    };

    // The start before this one ended while the layout was being opened.
    app._app
        .state::<AppState>()
        .storage()
        .facts()
        .set(Fact::OpeningLastLayout, &saved.to_string())
        .expect("set");
    let app = app.restart(FakeBackend::with_sample_sources);
    assert_eq!(opening(&app), None);
    assert_eq!(app.ok("layouts_left_closed", json!({})), true);
    assert_eq!(app.ok("layouts_left_closed", json!({})), false);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(open(&app), 0);

    // Once is enough: the user may have closed what caused it. A start that
    // goes well leaves nothing behind.
    let app = app.restart(FakeBackend::with_sample_sources);
    wait_until("the layout was not opened", || open(&app) == 2);
    wait_until("the start still counts as failed", || {
        opening(&app).is_none()
    });
    assert_eq!(app.ok("layouts_left_closed", json!({})), false);

    // Opening it goes wrong without ending the app: not again next time,
    // however well the app ends.
    let broken_backend = |events| {
        let backend = FakeBackend::with_sample_sources(events);
        backend.handle().panic_next(FakeCall::CreateSurface);
        backend
    };
    let app = app.restart(broken_backend);
    let layouts = app._app.state::<Arc<LayoutService>>().inner().clone();
    std::thread::sleep(Duration::from_millis(300));
    layouts.engine_answered();
    layouts.last_layout_is_fine();
    assert_eq!(opening(&app), Some(saved.to_string()));
    let app = app.restart(broken_backend);
    assert_eq!(app.ok("layouts_left_closed", json!({})), true);

    // The note is about that layout alone, and only until it opens again.
    let app = app.restart(broken_backend);
    wait_until("the layout was not tried", || opening(&app).is_some());
    std::thread::sleep(Duration::from_millis(300));
    app.ok("layout_restore", json!({ "id": saved }));
    assert_eq!(opening(&app), None);
}

#[test]
fn what_is_open_when_the_app_goes_down_after_a_start_stays_closed() {
    let app = TestApp::start("layout-watch");
    let (ids, first) = save_work(&app);
    let layouts = app._app.state::<Arc<LayoutService>>().inner().clone();
    // A start that is watched for longer than this test takes.
    restore_last_in_background(layouts, Duration::from_secs(3600)).expect("start");
    let noted = || {
        let state = app._app.state::<AppState>();
        let storage = state.storage();
        storage.facts().get(Fact::OpeningLastLayout).expect("read")
    };
    assert_eq!(noted(), Some(first["id"].to_string()));
    // The user saves it under another name, which is then the last one.
    wait_until("the layout was not opened", || {
        let open = app.ok("overlay_list", json!({}));
        open.as_array().is_some_and(|open| open.len() == 4)
    });
    let second = app.ok("layout_save", json!({ "name": "Copy", "overlays": ids }));
    wait_until("the note is about the old one", || {
        noted() == Some(second["id"].to_string())
    });
}

#[test]
fn a_command_that_goes_wrong_is_answered() {
    let mut fake = None;
    let app = TestApp::start_on("command-panic", |events| {
        let backend = FakeBackend::with_sample_sources(events);
        fake = Some(backend.handle());
        backend
    });
    fake.expect("backend was created")
        .panic_next(FakeCall::CreateSurface);
    let request = json!({ "request": { "target": { "kind": "window", "id": 101 } } });
    let error = app
        .invoke("overlay_create", request.clone())
        .expect_err("the panic");
    assert_eq!(error["code"], "internal");
    app.ok("overlay_create", request);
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

// Phase 9: licensing. Every feature the commands or the engine lock is tried
// in the free version and in Pro.

fn create_window(id: u32) -> Value {
    json!({ "request": { "target": { "kind": "window", "id": id } } })
}

#[test]
fn a_new_user_has_the_free_version_and_a_key_unlocks_pro() {
    let app = TestApp::start_free("license-flow");
    let free = json!({
        "tier": "free",
        "capabilities": { "maxOverlays": 1, "features": [] },
        "license": null,
        "storedKeyRejected": false,
        "devicesPerLicense": 2,
    });
    assert_eq!(app.ok("license_status", json!({})), free);

    for key in ["", "ULO1-NOT-A-KEY", "hello"] {
        let error = app
            .invoke("license_activate", json!({ "key": key }))
            .expect_err("not a key");
        assert_eq!(error["code"], "licenseInvalid");
    }
    let foreign = crate::licensing::testing::TestSeller::new().key(1);
    let error = app
        .invoke("license_activate", json!({ "key": foreign }))
        .expect_err("signed by someone else");
    assert_eq!(error["code"], "licenseInvalid");
    assert_eq!(app.ok("license_status", json!({})), free);

    let pro = app.ok("license_activate", json!({ "key": app.license_key() }));
    assert_eq!(pro["tier"], "pro");
    assert_eq!(pro["capabilities"]["maxOverlays"], Value::Null);
    assert_eq!(
        pro["license"],
        json!({ "number": "0000-0000-0000-ABCD", "devices": 2, "issuedAt": 1_800_000_000 })
    );
    assert_eq!(app.ok("license_status", json!({})), pro);

    // A wrong key does not take the license away.
    app.invoke("license_activate", json!({ "key": foreign }))
        .expect_err("signed by someone else");
    assert_eq!(app.ok("license_status", json!({})), pro);

    assert_eq!(app.ok("license_remove", json!({})), free);
}

#[test]
fn the_stored_key_is_checked_again_at_every_start() {
    use crate::licensing::Licensing;
    use crate::licensing::testing::TestSeller;
    use crate::overlays::{EngineHost, OverlayService};
    use crate::shortcuts::testing::storage_hook;
    use std::sync::{Arc, Mutex};
    use ulo_storage::Storage;

    let seller = TestSeller::new();
    let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
    let start = |verifier| {
        let host: Arc<dyn OverlayService> = EngineHost::start(
            FakeBackend::with_sample_sources,
            &ulo_core::Settings::default(),
            Box::new(|_| {}),
        )
        .expect("start host");
        Licensing::start(verifier, storage_hook(storage.clone()), host)
    };
    start(seller.verifier())
        .activate(&seller.key(7))
        .expect("activate");
    assert!(start(seller.verifier()).status().license.is_some());

    // Someone else's app, or a key written into the database by hand.
    let status = start(TestSeller::new().verifier()).status();
    assert_eq!(status.tier, ulo_core::plan::Tier::Free);
    assert!(status.stored_key_rejected);
    // It is kept, for a version of the app that accepts it.
    assert!(start(seller.verifier()).status().license.is_some());
}

#[test]
fn the_free_version_has_one_overlay_and_the_preview_does_not_count() {
    let app = TestApp::start_free("license-overlays");
    let preview = |target: Value| json!({ "request": { "target": target, "preview": true } });
    let monitor = json!({ "kind": "monitor", "id": 1 });

    // Everything can be previewed, before and after the one overlay exists.
    let first = app.ok("overlay_create", preview(monitor.clone()));
    assert_eq!(first["preview"], true);
    let overlay = app.ok("overlay_create", create_window(101));
    assert_eq!(overlay["preview"], false);
    let second = app.ok("overlay_create", preview(monitor));
    let ids = |list: Value| -> Vec<Value> {
        let list = list.as_array().expect("overlays");
        list.iter().map(|info| info["id"].clone()).collect()
    };
    assert_eq!(
        ids(app.ok("overlay_list", json!({}))),
        [overlay["id"].clone(), second["id"].clone()],
        "a new preview takes the place of the one before"
    );

    let error = app
        .invoke("overlay_create", create_window(103))
        .expect_err("a second overlay");
    assert_eq!(error["code"], "needsPro");

    // Hiding it does not make room, closing it does.
    app.ok(
        "overlay_update",
        json!({ "id": overlay["id"], "patch": { "visible": false } }),
    );
    app.invoke("overlay_create", create_window(103))
        .expect_err("still a second overlay");
    app.ok("overlay_close", json!({ "id": overlay["id"] }));
    app.ok("overlay_create", create_window(103));

    app.ok("license_activate", json!({ "key": app.license_key() }));
    app.ok("overlay_create", create_window(101));
}

#[test]
fn the_free_version_refuses_what_belongs_to_pro_and_pro_allows_it() {
    let app = TestApp::start_free("license-gates");
    let id = app.ok("overlay_create", create_window(101))["id"].clone();
    let update = |patch: Value| ("overlay_update", json!({ "id": id, "patch": patch }));
    let setting = |patch: Value| ("settings_update", json!({ "patch": patch }));
    let locked = [
        update(json!({ "target": { "kind": "monitor", "id": 1 } })),
        update(json!({ "target": { "kind": "window", "id": 101 },
                       "style": { "cornerRadius": 8 } })),
        update(json!({ "view": { "fit": "cover" } })),
        update(json!({ "view": { "zoomPercent": 200 } })),
        update(json!({ "aspectLocked": true })),
        setting(json!({ "adaptiveRefresh": false })),
        setting(json!({ "resolutionScalePercent": 50 })),
        setting(json!({ "snappingEnabled": false })),
        setting(json!({ "snapDistancePx": 30 })),
        setting(json!({ "restoreLastLayout": true })),
        (
            "shortcut_set",
            json!({ "action": "toggleAll", "accelerator": "F9" }),
        ),
        (
            "shortcut_set",
            json!({ "action": format!("overlay:{id}:toggle"), "accelerator": "F10" }),
        ),
    ];
    let overlays = app.ok("overlay_list", json!({}));
    let settings = app.ok("settings_get", json!({}));
    let shortcuts = app.ok("shortcuts_list", json!({}));
    for (command, args) in &locked {
        let error = app.invoke(command, args.clone()).expect_err("part of Pro");
        assert_eq!(error["code"], "needsPro", "{command} {args}");
    }
    assert_eq!(app.ok("overlay_list", json!({})), overlays);
    assert_eq!(app.ok("settings_get", json!({})), settings);
    assert_eq!(app.ok("shortcuts_list", json!({})), shortcuts);

    app.ok("license_activate", json!({ "key": app.license_key() }));
    for (command, args) in &locked {
        app.ok(command, args.clone());
    }
}

#[test]
fn the_free_version_keeps_what_it_promises() {
    let app = TestApp::start_free("license-free");
    let region = json!({ "request": {
        "target": { "kind": "monitor", "id": 1 },
        "crop": { "x": 0, "y": 0, "width": 640, "height": 360 },
        "clickThrough": true,
    } });
    let id = app.ok("overlay_create", region)["id"].clone();
    for patch in [
        json!({ "opacityPercent": 40 }),
        json!({ "alwaysOnTop": false }),
        json!({ "frozen": true }),
        json!({ "refreshRate": "fps60" }),
        json!({ "excludeFromCapture": true, "sensitive": true }),
        json!({ "frame": { "x": 10, "y": 10, "width": 800, "height": 450 } }),
    ] {
        app.ok("overlay_update", json!({ "id": id, "patch": patch }));
    }
    app.ok(
        "settings_update",
        json!({ "patch": { "closeToTray": false, "defaultOpacityPercent": 60 } }),
    );
    app.ok(
        "shortcut_set",
        json!({ "action": "emergency", "accelerator": "Ctrl+F12" }),
    );
    app.ok(
        "shortcut_set",
        json!({ "action": "toggleFreeze", "accelerator": null }),
    );
    app.ok("shortcut_reset", json!({ "action": "toggleFreeze" }));
}

#[test]
fn removing_the_license_keeps_what_was_set_up_and_the_way_out() {
    let app = TestApp::start("license-removed");
    for target in [101, 103] {
        app.ok(
            "overlay_create",
            json!({ "request": {
                "target": { "kind": "window", "id": target },
                "clickThrough": true,
                "style": { "cornerRadius": 12 },
                "view": { "zoomPercent": 300 },
            } }),
        );
        app.next_announcement();
    }
    app.ok(
        "settings_update",
        json!({ "patch": { "resolutionScalePercent": 50 } }),
    );
    app.ok("license_remove", json!({}));
    assert_eq!(
        app.ok("overlay_list", json!({})).as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        app.ok(
            "settings_update",
            json!({ "patch": { "closeToTray": false } })
        )["resolutionScalePercent"],
        50
    );

    app.ok("overlays_emergency_recover", json!({}));
    let overlays = app.next_announcement();
    for overlay in overlays.as_array().expect("overlays") {
        assert_eq!(overlay["config"]["visible"], false);
        assert_eq!(overlay["config"]["clickThrough"], false);
        assert_eq!(overlay["config"]["style"]["cornerRadius"], 12);
    }
    assert_eq!(
        app.ok("settings_reset", json!({}))["resolutionScalePercent"],
        100
    );
}

// Phases 8 and 9 together: layouts belong to Pro.

#[test]
fn layouts_are_saved_and_opened_in_pro_and_can_be_tidied_up_without_it() {
    let app = TestApp::start_free("license-layouts");
    let overlay = app.ok("overlay_create", create_window(101))["id"].clone();
    let save = json!({ "name": "One", "overlays": [overlay] });
    let error = app.invoke("layout_save", save.clone()).expect_err("free");
    assert_eq!(error["code"], "needsPro");
    assert_eq!(app.ok("layouts_list", json!({})), json!([]));

    app.ok("license_activate", json!({ "key": app.license_key() }));
    let one = app.ok("layout_save", save)["id"].clone();
    app.ok("layout_restore", json!({ "id": one }));
    let overlay = app.ok("overlay_list", json!({}))[0]["id"].clone();
    let update = json!({ "id": one, "overlays": [overlay] });
    app.ok("layout_update", update.clone());

    app.ok("license_remove", json!({}));
    let open = app.ok("overlay_list", json!({}));
    for (command, args) in [
        ("layout_update", update),
        ("layout_restore", json!({ "id": one })),
        ("layout_restore", json!({ "id": one, "keepOpen": true })),
    ] {
        let error = app.invoke(command, args).expect_err(command);
        assert_eq!(error["code"], "needsPro", "{command}");
    }
    assert_eq!(app.ok("overlay_list", json!({})), open);
    app.ok("layout_details", json!({ "id": one }));
    app.ok("layout_rename", json!({ "id": one, "name": "Kept" }));
    app.ok("layouts_reorder", json!({ "ids": [one] }));
    app.ok("layout_delete", json!({ "id": one }));
    assert_eq!(app.ok("layouts_list", json!({})), json!([]));
}

#[test]
fn the_last_layout_does_not_open_by_itself_without_a_license() {
    let app = TestApp::start("license-startup");
    app.ok(
        "settings_update",
        json!({ "patch": { "restoreLastLayout": true } }),
    );
    save_work(&app);
    app.ok("license_remove", json!({}));
    let app = app.restart(FakeBackend::with_sample_sources);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));
    // The choice is kept for the day the license is back.
    assert_eq!(app.ok("settings_get", json!({}))["restoreLastLayout"], true);
}

#[test]
fn the_capture_preview_is_no_part_of_a_layout() {
    let app = TestApp::start("layout-preview");
    let (ids, work) = save_work(&app);
    let request = json!({ "request": {
        "target": { "kind": "monitor", "id": 1 }, "preview": true,
    } });
    let preview = app.ok("overlay_create", request)["id"].clone();
    let save = json!({ "name": "All", "overlays": [ids[0], preview] });
    let error = app.invoke("layout_save", save).expect_err("a preview");
    assert_eq!(error["code"], "invalidInput");

    // It belongs to the capture screen, so a layout does not close it.
    app.ok("layout_restore", json!({ "id": work["id"] }));
    let open = app.ok("overlay_list", json!({}));
    let open = open.as_array().expect("a list");
    assert_eq!(open.len(), 3);
    assert!(open.iter().any(|overlay| overlay["id"] == preview));
}

// Phase 11: first start, permissions, updates, working offline and the log.

fn wait_until(what: &str, mut holds: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !holds() {
        assert!(started.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn version_99() -> ulo_core::update::UpdateDetails {
    ulo_core::update::UpdateDetails {
        version: "99.0.0".into(),
        notes: Some("Better.".into()),
    }
}

#[test]
fn the_introduction_is_shown_once_and_the_app_stays_offline_before_it() {
    let app = TestApp::start("introduction");
    let updates = app.updates();
    assert_eq!(app.ok("onboarding_needed", json!({})), json!(true));
    // The switch is on, but the user has not seen it yet.
    std::thread::sleep(Duration::from_millis(50));
    assert!(updates.went_online().is_empty());

    app.ok("onboarding_finish", json!({}));
    assert_eq!(app.ok("onboarding_needed", json!({})), json!(false));
    wait_until("it looks for updates", || !updates.went_online().is_empty());

    let app = app.restart(FakeBackend::with_sample_sources);
    assert_eq!(app.ok("onboarding_needed", json!({})), json!(false));
    app.ok("settings_reset", json!({}));
    assert_eq!(app.ok("onboarding_needed", json!({})), json!(false));
}

#[test]
fn switched_off_in_the_introduction_the_app_never_looks_for_updates() {
    let app = TestApp::start("updates-off");
    let updates = app.updates();
    app.ok(
        "settings_update",
        json!({ "patch": { "checkForUpdates": false } }),
    );
    app.ok("onboarding_finish", json!({}));
    let error = app
        .invoke("update_check", json!({}))
        .expect_err("switched off");
    assert_eq!(error["code"], "updatesOff");
    let app = app.restart(FakeBackend::with_sample_sources);
    std::thread::sleep(Duration::from_millis(50));
    assert!(updates.went_online().is_empty());

    // On again, it does.
    app.ok(
        "settings_update",
        json!({ "patch": { "checkForUpdates": true } }),
    );
    wait_until("it looks for updates", || !updates.went_online().is_empty());
}

#[test]
fn the_introduction_goes_by_the_switch_that_is_stored() {
    let app = TestApp::start("updates-stored");
    // The app started on a stand-in that says "on"; the user has it off.
    let patch = ulo_core::SettingsPatch {
        check_for_updates: Some(false),
        ..Default::default()
    };
    let state = app.webview.state::<crate::state::AppState>();
    state.storage().settings().update(&patch).expect("update");

    app.ok("onboarding_finish", json!({}));
    std::thread::sleep(Duration::from_millis(50));
    assert!(app.updates().went_online().is_empty());
}

#[test]
fn a_database_that_was_damaged_does_not_bring_the_introduction_back() {
    // A folder of its own: Windows does not let anyone write over the
    // database of an app that ran in this process.
    let other = TestApp::start("damaged");
    let (seller, updates) = (other.seller(), other.updates());
    let directory = other.directory.join("damaged");
    std::fs::create_dir(&directory).expect("create directory");
    std::fs::write(directory.join(crate::DATABASE_FILE), "no database").expect("damage");
    let start = || {
        TestApp::start_in(
            directory.clone(),
            seller.clone(),
            updates.clone(),
            FakeBackend::with_sample_sources,
        )
    };
    let app = start();
    assert_eq!(
        app.ok("storage_status", json!({}))["health"],
        "recoveredFromCorruption"
    );
    assert_eq!(app.ok("onboarding_needed", json!({})), json!(false));
    // The settings are defaults now. Whether the user had the update check
    // on is not known, so this run does not go online by itself.
    std::thread::sleep(Duration::from_millis(50));
    assert!(updates.went_online().is_empty());
    app.ok("storage_acknowledge_recovery", json!({}));
    assert_eq!(app.ok("onboarding_needed", json!({})), json!(false));
}

#[test]
fn an_update_goes_through_the_commands_and_the_event() {
    let app = TestApp::start("update");
    let updates = app.updates();
    let events = app.listen(ulo_core::update::UPDATES_CHANGED_EVENT);
    let next = |stage: &str| loop {
        let status = events
            .recv_timeout(Duration::from_secs(10))
            .expect("the updates were announced");
        if status["stage"] == stage {
            return status;
        }
    };
    assert_eq!(
        app.ok("update_status", json!({})),
        json!({
            "supported": true,
            "stage": "idle",
            "update": null,
            "progressPercent": null,
            "problem": null,
            "checkedAt": null,
            "updatedFrom": null,
        })
    );
    app.ok("overlay_create", create_window(101));

    updates.answer_check(Ok(Some(version_99())));
    assert_eq!(app.ok("update_check", json!({}))["stage"], "checking");
    let status = next("available");
    assert_eq!(
        status["update"],
        json!({ "version": "99.0.0", "notes": "Better." })
    );
    assert!(status["checkedAt"].is_number());

    updates.answer_download(Ok(()));
    app.ok("update_download", json!({}));
    next("ready");
    assert_eq!(
        app.ok("overlay_list", json!({})).as_array().map(Vec::len),
        Some(1)
    );

    // The installer gets as far as ending the app, as on Windows.
    updates.answer_install(true, Ok(()));
    app.ok("update_install", json!({}));
    next("installing");
    let outside = app.outside();
    wait_until("the app restarts", || outside.calls().restarts == 1);
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));

    // The next start knows that it was updated. In this test it is still
    // the same version, so the update did not work.
    let app = app.restart(FakeBackend::with_sample_sources);
    assert!(app.was_asked_for);
    assert_eq!(
        app.ok("update_status", json!({}))["problem"],
        "installFailed"
    );
    let app = app.restart(FakeBackend::with_sample_sources);
    assert!(!app.was_asked_for);
    assert_eq!(app.ok("update_status", json!({}))["problem"], json!(null));
}

#[test]
fn a_restart_the_user_asked_for_shows_the_window_again_once() {
    let app = TestApp::start("restart");
    app.ok("app_restart", json!({}));
    assert_eq!(app.outside().calls().restarts, 1);
    let app = app.restart(FakeBackend::with_sample_sources);
    assert!(app.was_asked_for);
    let app = app.restart(FakeBackend::with_sample_sources);
    assert!(!app.was_asked_for);
}

#[test]
fn the_log_folder_and_the_permission_page_are_opened_by_the_system() {
    let app = TestApp::start("open");
    let outside = app.outside();
    app.ok("logs_open", json!({}));
    let folder = outside.calls().opened.pop().expect("opened");
    assert!(std::path::Path::new(&folder).is_dir());

    for (permission, page) in [
        ("screenRecording", "Privacy_ScreenCapture"),
        ("accessibility", "Privacy_Accessibility"),
    ] {
        let arguments = json!({ "permission": permission });
        if cfg!(target_os = "macos") {
            app.ok("permission_settings_open", arguments);
            let opened = outside.calls().opened.pop().expect("opened");
            assert!(opened.to_string_lossy().ends_with(page));
        } else {
            let error = app
                .invoke("permission_settings_open", arguments)
                .expect_err("only macOS has it");
            assert_eq!(error["code"], "unsupported");
            assert!(outside.calls().opened.is_empty());
        }
    }

    if cfg!(target_os = "macos") {
        // An app on a Mac looks beside its own folder, as in a bundle, and
        // that place has to exist.
        let program = std::env::current_exe().expect("path of the test");
        let folder = program.parent().expect("its folder").join("../Resources");
        std::fs::create_dir_all(folder).expect("create the folder");
    }
    app.ok("licenses_open", json!({}));
    let file = outside.calls().opened.pop().expect("opened");
    assert!(std::path::Path::new(&file).ends_with("THIRD_PARTY_NOTICES.txt"));

    outside.calls().refuse_to_open = true;
    for command in ["logs_open", "licenses_open"] {
        let error = app
            .invoke(command, json!({}))
            .expect_err("the system refused");
        assert_eq!(error["code"], "internal", "{command}");
    }
}

/// A Mac on which the user has said no: everything that needs the
/// permission says so, everything else works, and nothing has to be set up
/// again once the permission is there.
#[test]
fn without_the_permission_the_app_says_so_and_recovers() {
    let mut fake = None;
    let app = TestApp::start_on("permission", |events| {
        let backend = FakeBackend::with_sample_sources(events);
        let handle = backend.handle();
        handle.set_permission(PermissionState::Denied);
        handle.set_capabilities(BackendCapabilities {
            needs_permission: true,
            ..handle_capabilities()
        });
        fake = Some(handle);
        backend
    });
    let fake = fake.expect("backend was created");

    let status = app.ok("capture_status", json!({}));
    assert_eq!(status["permission"], "denied");
    assert_eq!(status["capabilities"]["needsPermission"], true);
    // Asking again changes nothing: the system only asks once.
    assert_eq!(app.ok("capture_request_permission", json!({})), "denied");
    for (command, arguments) in [
        ("sources_list", json!({})),
        ("overlay_create", create_window(101)),
    ] {
        let error = app.invoke(command, arguments).expect_err("no permission");
        assert_eq!(error["code"], "permissionDenied", "{command}");
    }
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));
    app.ok("settings_get", json!({}));
    app.ok("overlays_emergency_recover", json!({}));

    fake.set_permission(PermissionState::Granted);
    assert_eq!(app.ok("capture_status", json!({}))["permission"], "granted");
    app.ok("overlay_create", create_window(101));
}

/// What a fake backend can do unless a test changes it.
fn handle_capabilities() -> BackendCapabilities {
    FakeBackend::new().capabilities()
}

/// Goes through the core of the app with no network: the update server
/// cannot be reached and nothing else is ever asked for.
#[test]
fn every_core_feature_works_without_a_network() {
    let app = TestApp::start_free("offline");
    let updates = app.updates();
    app.ok("onboarding_finish", json!({}));
    wait_until("it tries once", || updates.went_online() == ["check"]);

    // A license key is checked on this computer.
    let status = app.ok("license_activate", json!({ "key": app.license_key() }));
    assert_eq!(status["tier"], "pro");

    app.ok("sources_list", json!({}));
    let id = app.ok("overlay_create", create_window(101))["id"].clone();
    app.ok("overlay_create", create_window(102));
    for patch in [
        json!({ "visible": false }),
        json!({ "visible": true, "opacityPercent": 40, "clickThrough": true }),
        json!({ "frozen": true }),
    ] {
        app.ok("overlay_update", json!({ "id": id, "patch": patch }));
    }
    app.ok("privacy_mode_set", json!({ "on": true }));
    app.ok("privacy_mode_set", json!({ "on": false }));
    app.ok(
        "settings_update",
        json!({ "patch": { "appearance": "dark" } }),
    );
    app.ok(
        "shortcut_set",
        json!({ "action": "toggleAll", "accelerator": "Ctrl+Alt+F9" }),
    );
    let ids: Vec<Value> = app
        .ok("overlay_list", json!({}))
        .as_array()
        .expect("list")
        .iter()
        .map(|overlay| overlay["id"].clone())
        .collect();
    let layout = app.ok("layout_save", json!({ "name": "Offline", "overlays": ids }));
    app.ok("layout_restore", json!({ "id": layout["id"] }));
    app.ok("overlays_emergency_recover", json!({}));

    // Asked for, the update check says why it did not work, and that is all.
    app.ok("update_check", json!({}));
    wait_until("it reports", || {
        app.ok("update_status", json!({}))["problem"] == "offline"
    });
    assert_eq!(updates.went_online(), ["check", "check"]);
}

/// Goes through what the app logs about with sources, layouts and a key
/// that carry telltale words, and looks for them in the log.
#[test]
fn nothing_personal_reaches_the_log() {
    let log = crate::logging::testing::of_this_run();
    let mut fake = None;
    let app = TestApp::start_on("log", |events| {
        let backend = FakeBackend::with_sample_sources(events);
        fake = Some(backend.handle());
        backend
    });
    let fake = fake.expect("backend was created");
    let mut sources = ulo_core::engine::fake::sample_sources();
    for window in &mut sources.windows {
        window.title = "Zebrafish salary letter".into();
        window.app_name = "Zebrafish app".into();
        window.app_key = "zebrafish.exe".into();
    }
    for monitor in &mut sources.monitors {
        monitor.name = "Zebrafish monitor".into();
    }
    fake.set_sources(sources);

    for (opacity, call) in [
        (51, FakeCall::ListSources),
        (52, FakeCall::StartSession),
        (53, FakeCall::CreateSurface),
        (54, FakeCall::Connect),
        (55, FakeCall::Apply),
    ] {
        fake.fail_next(call, BackendError::Failed("telltale-log-marker".into()));
        let _ = app.invoke("sources_list", json!({}));
        let _ = app.invoke("overlay_create", create_window(101));
        for overlay in app.ok("overlay_list", json!({})).as_array().expect("list") {
            let patch = json!({ "id": overlay["id"], "patch": { "opacityPercent": opacity } });
            let _ = app.invoke("overlay_update", patch);
            // Closed, or the next round shares its capture and starts none.
            app.ok("overlay_close", json!({ "id": overlay["id"] }));
        }
    }
    let created = app.ok("overlay_create", create_window(102));
    assert_eq!(
        created["config"]["source"]["label"],
        "Zebrafish salary letter"
    );
    let id = created["id"].clone();
    app.ok("input_request_permission", json!({}));
    app.ok(
        "overlay_update",
        json!({ "id": id, "patch": { "interactive": true } }),
    );
    let layout = app.ok(
        "layout_save",
        json!({ "name": "Zebrafish layout", "overlays": [id] }),
    );
    let session = fake
        .session_for(ulo_core::engine::CaptureTarget::window(102))
        .expect("session");
    fake.end_session(session.id, ulo_core::engine::SessionEndReason::SourceClosed);
    let _ = app.invoke("overlay_reconnect", json!({ "id": id }));
    let _ = app.invoke("overlay_recovery_candidates", json!({ "id": id }));
    app.ok("layout_restore", json!({ "id": layout["id"] }));
    let _ = app.invoke(
        "license_activate",
        json!({ "key": "ULO-ZEBRAFISH-NOT-A-KEY" }),
    );

    // The frontend's part: a command that fails to read its arguments.
    let _ = app.invoke("layout_save", json!({ "name": 5 }));

    let text = log.text();
    // It did log: the failures are there.
    assert!(text.contains("telltale-log-marker"), "{text}");
    assert!(!text.to_lowercase().contains("zebrafish"), "{text}");
}
