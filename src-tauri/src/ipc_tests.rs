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

    fn next_announcement(&self) -> Value {
        self.announced
            .recv_timeout(Duration::from_secs(10))
            .expect("the overlays were announced")
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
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
