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
    fn start(name: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("ulo-ipc-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create temp dir");

        let app = crate::with_commands(mock_builder())
            .build(tauri::generate_context!())
            .expect("build app");
        crate::install(&app, Some(directory.join("app.db"))).expect("install state");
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
    let status = app.ok("capture_status", json!({}));
    assert!(status["capabilities"]["captureSupported"].is_boolean());
    assert!(status["capabilities"]["canHideCursor"].is_boolean());
    assert!(status["capabilities"]["canExcludeFromCapture"].is_boolean());
    assert!(status["capabilities"]["needsPermission"].is_boolean());
    assert!(matches!(
        status["permission"].as_str(),
        Some("granted" | "denied")
    ));
    assert!(matches!(
        app.ok("capture_request_permission", json!({})).as_str(),
        Some("granted" | "denied")
    ));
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

/// On Windows and macOS the real backends arrive with Phases 4W and 4M.
/// Until then creating an overlay is refused cleanly, and nothing is announced.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn without_a_backend_overlays_are_refused_cleanly() {
    let app = TestApp::start("unavailable");
    let request = json!({ "request": { "target": { "kind": "monitor", "id": 1 } } });
    let error = app
        .invoke("overlay_create", request)
        .expect_err("no backend yet");
    assert_eq!(error["code"], "unsupported");
    assert_eq!(
        app.invoke("sources_list", json!({}))
            .expect_err("no backend")["code"],
        "unsupported"
    );
    assert_eq!(app.ok("overlay_list", json!({})), json!([]));
    assert!(app.announced.try_recv().is_err());
}

/// Development builds on other systems run on the fake backend, which lets
/// the whole path be exercised: list, create, update, settings, close.
#[cfg(all(debug_assertions, not(any(windows, target_os = "macos"))))]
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
