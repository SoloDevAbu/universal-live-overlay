//! AI agents against the whole app: a real helper that speaks MCP on one
//! side, the commands of the window on the other, and the channel of the
//! operating system in between.

use std::time::Instant;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::runtime::Runtime;
use ulo_core::agent::AGENTS_CHANGED_EVENT;

use super::*;
use crate::actions::Shell;

const PATIENCE: Duration = Duration::from_secs(30);

struct Agent {
    runtime: Runtime,
    read: Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
    write: tokio::io::WriteHalf<DuplexStream>,
    next_id: u32,
}

impl Agent {
    /// An agent as the user sets one up: they type a name and pass the key on.
    fn add(app: &TestApp, name: &str) -> Self {
        let added = app.ok("agent_add", json!({ "name": name }));
        Self::with_key(app, added["key"].as_str().expect("key"))
    }

    fn with_key(app: &TestApp, key: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let (near, far) = tokio::io::duplex(1 << 20);
        let (input, output) = tokio::io::split(far);
        let (directory, key) = (app.directory.clone(), key.to_owned());
        runtime.spawn(async move {
            ulo_agent::serve_helper(directory, Some(&key), "1", input, output).await
        });
        let (read, write) = tokio::io::split(near);
        let mut agent = Self {
            runtime,
            read: BufReader::new(read).lines(),
            write,
            next_id: 1,
        };
        agent.send(json!({ "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "1" },
        }}));
        agent.receive(0);
        agent.send(json!({ "method": "notifications/initialized" }));
        agent
    }

    fn send(&mut self, mut message: Value) {
        message["jsonrpc"] = json!("2.0");
        let line = format!("{message}\n");
        self.runtime
            .block_on(self.write.write_all(line.as_bytes()))
            .expect("send");
    }

    fn receive(&mut self, id: u32) -> Value {
        let next = async { tokio::time::timeout(PATIENCE, self.read.next_line()).await };
        let line = self.runtime.block_on(next).expect("in time").expect("read");
        let answer: Value = serde_json::from_str(&line.expect("open")).expect("JSON");
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// Calls a tool without waiting for the answer.
    fn start(&mut self, tool: &str, arguments: Value) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "id": id, "method": "tools/call", "params": {
            "name": tool, "arguments": arguments,
        }}));
        id
    }

    fn finish(&mut self, id: u32) -> Result<Value, String> {
        let answer = self.receive(id);
        let result = &answer["result"];
        if result["isError"] == true {
            let text = result["content"][0]["text"].as_str();
            Err(text.expect("text").to_owned())
        } else {
            assert!(result.is_object(), "{answer}");
            Ok(result["structuredContent"].clone())
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let id = self.start(tool, arguments);
        self.finish(id)
    }

    fn done(&mut self, tool: &str, arguments: Value) -> Value {
        self.call(tool, arguments)
            .unwrap_or_else(|text| panic!("{tool}: {text}"))
    }

    /// Calls a tool, checks what the user is asked and answers for them.
    fn asked(
        &mut self,
        app: &TestApp,
        tool: &str,
        arguments: Value,
        reasons: Value,
        allow: bool,
    ) -> Result<Value, String> {
        let id = self.start(tool, arguments);
        let question = app.question();
        assert_eq!(question["reasons"], reasons, "{question}");
        app.reply(&question, allow);
        let result = self.finish(id);
        assert_eq!(app.agents()["question"], Value::Null);
        result
    }

    /// Opens a small overlay of the agent's own.
    fn overlay(&mut self) -> Value {
        let request = json!({ "source": { "kind": "window", "id": 101 } });
        self.done("create_overlay", request)["overlay"]["id"].clone()
    }
}

impl TestApp {
    fn start_with_agents(name: &str) -> Self {
        let app = Self::start(name);
        app.let_agents_in(true);
        app
    }

    fn let_agents_in(&self, on: bool) {
        self.ok(
            "settings_update",
            json!({ "patch": { "agentControl": on } }),
        );
    }

    fn agents(&self) -> Value {
        self.ok("agents_status", json!({}))
    }

    fn wait_for(&self, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let status = self.agents();
            if holds(&status) {
                return status;
            }
            assert!(start.elapsed() < PATIENCE, "never {what}: {status}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn question(&self) -> Value {
        let status = self.wait_for("asked", |status| status["question"].is_object());
        status["question"].clone()
    }

    fn reply(&self, question: &Value, allow: bool) {
        self.ok(
            "agent_consent_answer",
            json!({ "id": question["id"], "allow": allow }),
        );
    }

    fn overlays(&self) -> Vec<Value> {
        let overlays = self.ok("overlay_list", json!({}));
        overlays.as_array().expect("list").clone()
    }

    /// The latest entries of the activity list, the newest first.
    fn activity(&self, count: usize) -> Vec<(String, String)> {
        let status = self.agents();
        let entries = status["activity"].as_array().expect("activity").iter();
        entries
            .take(count)
            .map(|entry| {
                let text = |key: &str| entry[key].as_str().expect("text").to_owned();
                (text("deed"), text("outcome"))
            })
            .collect()
    }

    fn stop_agents(&self) {
        let agents = self._app.state::<Arc<crate::agents::AgentService>>();
        agents.pause();
    }
}

fn deed(deed: &str, outcome: &str) -> (String, String) {
    (deed.to_owned(), outcome.to_owned())
}

#[test]
fn agents_come_in_only_with_pro_the_switch_and_a_key() {
    let app = TestApp::start_free("agents-door");
    assert_eq!(app.agents()["access"], "off");
    for (command, arguments) in [
        ("agent_add", json!({ "name": "Helper" })),
        (
            "settings_update",
            json!({ "patch": { "agentControl": true } }),
        ),
    ] {
        let refused = app.invoke(command, arguments).expect_err("free");
        assert_eq!(refused["code"], "needsPro");
    }

    app.ok("license_activate", json!({ "key": app.license_key() }));
    let mut agent = Agent::add(&app, "Helper");
    let refused = agent.call("get_status", json!({})).expect_err("off");
    assert!(refused.contains("not switched on"), "{refused}");

    app.let_agents_in(true);
    assert_eq!(app.agents()["access"], "on");
    let status = agent.done("get_status", json!({}));
    assert_eq!(status["may_capture_the_screen"], true);
    assert_eq!(status["monitors"].as_array().expect("monitors").len(), 2);
    let listed = &app.agents()["agents"][0];
    assert_eq!(
        (&listed["name"], &listed["connected"]),
        (&json!("Helper"), &json!(true))
    );
    assert!(listed["lastSeenAt"].is_number());

    // Without the license the door closes, whatever the switch says.
    app.ok("license_remove", json!({}));
    assert_eq!(app.agents()["access"], "off");
    assert_eq!(app.ok("settings_get", json!({}))["agentControl"], true);
    agent.call("get_status", json!({})).expect_err("no license");
    app.ok("license_activate", json!({ "key": app.license_key() }));
    agent.done("get_status", json!({}));

    // A removed agent is out at once, and its key never works again.
    app.ok("agent_remove", json!({ "id": listed["id"] }));
    let mut refused = String::new();
    for _ in 0..2 {
        refused = agent.call("get_status", json!({})).expect_err("removed");
    }
    assert!(refused.contains("does not accept this key"), "{refused}");
    assert_eq!(app.agents()["agents"], json!([]));

    // Everything back to the defaults closes it, too.
    app.ok("settings_reset", json!({}));
    assert_eq!(app.agents()["access"], "off");
}

#[test]
fn everyday_work_needs_no_consent() {
    let app = TestApp::start_with_agents("agents-everyday");
    let mut agent = Agent::add(&app, "Helper");
    let sources = agent.done("list_sources", json!({}));
    assert_eq!(sources["windows"][0]["app"], "Player");
    assert!(sources["windows"][0].get("title").is_none());

    let created = agent.done(
        "create_overlay",
        json!({
            "source": { "kind": "window", "id": sources["windows"][0]["id"] },
            "name": "Video", "corner_radius": 12, "opacity_percent": 80,
            "frame": { "x": 10, "y": 20, "width": 480, "height": 270 },
        }),
    );
    let id = created["overlay"]["id"].clone();
    assert_eq!(created["overlay"]["name"], "Video");
    assert_eq!(created["overlay"]["opened_by"], "agent");
    agent.done(
        "update_overlay",
        json!({ "overlay_id": id, "frame": { "x": 500 }, "shadow": true, "zoom_percent": 200 }),
    );
    let config = &app.overlays()[0]["config"];
    assert_eq!(
        config["frame"],
        json!({ "x": 500, "y": 20, "width": 480, "height": 270 })
    );
    assert_eq!(config["style"]["cornerRadius"], 12);
    assert_eq!(config["style"]["shadow"], true);
    assert_eq!(config["view"]["zoomPercent"], 200);

    agent.done(
        "save_layout",
        json!({ "name": "Work", "overlay_ids": [id] }),
    );
    agent.done("hide_all_overlays", json!({}));
    assert_eq!(app.overlays()[0]["config"]["visible"], false);
    agent.done("set_privacy_mode", json!({ "on": true }));
    agent.done("bring_overlays_on_screen", json!({}));
    agent.done("close_overlay", json!({ "overlay_id": id }));
    let layouts = agent.done("list_layouts", json!({}));
    assert_eq!(layouts["layouts"][0]["name"], "Work");
    let opened = agent.done(
        "open_layout",
        json!({ "layout_id": layouts["layouts"][0]["id"] }),
    );
    // What it opened is its own to close.
    let again = opened["opened_overlay_ids"][0].clone();
    agent.done("close_overlay", json!({ "overlay_id": again }));
    assert_eq!(app.overlays().len(), 0);

    assert_eq!(
        app.activity(3),
        [
            deed("closeOverlay", "done"),
            deed("openLayout", "done"),
            deed("closeOverlay", "done"),
        ]
    );
}

#[test]
fn what_needs_consent_happens_only_after_a_yes() {
    let app = TestApp::start_with_agents("agents-consent");
    let users = app.ok("overlay_create", create_window(102))["id"].clone();
    let layout = app.ok(
        "layout_save",
        json!({ "name": "Mine", "overlays": [users] }),
    );
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let through = json!({ "overlay_id": own, "click_through": true });
    let is_through = || app.overlays()[1]["config"]["clickThrough"] == true;

    let id = agent.start("update_overlay", through.clone());
    let question = app.question();
    assert_eq!(question["agent"], "Helper");
    assert_eq!(question["deed"], "changeOverlay");
    assert_eq!(question["appName"], "Player");
    assert_eq!(question["reasons"], json!(["clickThrough"]));
    assert!(!is_through(), "nothing happens while the user is asked");
    // An answer to another question is no answer.
    let stale = json!({ "id": 9999, "allow": true });
    app.invoke("agent_consent_answer", stale)
        .expect_err("stale");
    app.reply(&question, false);
    let refused = agent.finish(id).expect_err("no");
    assert!(refused.contains("did not allow"), "{refused}");
    assert!(!is_through());
    app.invoke(
        "agent_consent_answer",
        json!({ "id": question["id"], "allow": true }),
    )
    .expect_err("too late");

    agent
        .asked(
            &app,
            "update_overlay",
            through,
            json!(["clickThrough"]),
            true,
        )
        .expect("yes");
    assert!(is_through());

    let close = json!({ "overlay_id": users });
    agent
        .asked(
            &app,
            "close_overlay",
            close.clone(),
            json!(["closeOverlay"]),
            false,
        )
        .expect_err("no");
    assert_eq!(app.overlays().len(), 2);
    let delete = json!({ "layout_id": layout["id"] });
    agent
        .asked(
            &app,
            "delete_layout",
            delete.clone(),
            json!(["deleteLayout"]),
            false,
        )
        .expect_err("no");
    assert_eq!(app.ok("layouts_list", json!({}))[0]["name"], "Mine");
    agent
        .asked(&app, "delete_layout", delete, json!(["deleteLayout"]), true)
        .expect("yes");
    agent
        .asked(&app, "close_overlay", close, json!(["closeOverlay"]), true)
        .expect("yes");
    assert_eq!(app.overlays().len(), 1);
    assert_eq!(
        app.activity(4),
        [
            deed("closeOverlay", "allowed"),
            deed("deleteLayout", "allowed"),
            deed("deleteLayout", "refused"),
            deed("closeOverlay", "refused"),
        ]
    );
}

#[test]
fn overlays_do_not_cover_the_screen_without_consent() {
    let app = TestApp::start_with_agents("agents-cover");
    let users = app.ok("overlay_create", create_window(102))["id"].clone();
    let mut agent = Agent::add(&app, "Helper");
    let covers = json!(["coverScreen"]);
    let far = json!({ "x": 90000, "y": 0, "width": 1900, "height": 1000 });
    // An overlay without a place gets a small one.
    let own = agent.overlay();
    assert!(app.overlays()[1]["config"]["frame"]["width"].as_u64() < Some(960));
    // Neither a place out of sight nor an overlay of the user is a way
    // around the question.
    let request = json!({ "source": { "kind": "window", "id": 101 }, "frame": far });
    agent
        .asked(&app, "create_overlay", request, covers.clone(), false)
        .expect_err("no");
    let request = json!({ "overlay_id": users, "frame": far });
    agent
        .asked(&app, "update_overlay", request, covers.clone(), false)
        .expect_err("no");
    for overlay in [&own, &users] {
        let frame = json!({ "x": 0, "y": 0, "width": 900, "height": 700 });
        agent.done(
            "update_overlay",
            json!({ "overlay_id": overlay, "frame": frame }),
        );
    }
    let frame = json!({ "x": 900, "y": 0, "width": 900, "height": 700 });
    let request = json!({ "overlay_id": own, "frame": frame });
    agent
        .asked(&app, "update_overlay", request, covers, false)
        .expect_err("together with the one of the user");
}

#[test]
fn an_agent_does_not_choose_the_layout_of_the_next_start() {
    let app = TestApp::start_with_agents("agents-last-layout");
    let users = app.ok("overlay_create", create_window(102))["id"].clone();
    app.ok(
        "layout_save",
        json!({ "name": "Mine", "overlays": [users] }),
    );
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let layout = json!({ "name": "Test", "overlay_ids": [own] });
    let saved = agent.done("save_layout", layout);
    let request = json!({ "layout_id": saved["layout_id"], "keep_open": true });
    agent.done("open_layout", request);
    let layouts = app.ok("layouts_list", json!({}));
    let used = |name: &str| {
        let mut layouts = layouts.as_array().expect("list").iter();
        let layout = layouts.find(|layout| layout["name"] == name);
        layout.expect("layout")["lastUsedAt"].clone()
    };
    assert!(used("Mine").is_number(), "{layouts}");
    assert_eq!(used("Test"), Value::Null);
}

#[test]
fn a_new_name_for_an_overlay_of_the_user_is_shown_to_them() {
    let app = TestApp::start_with_agents("agents-rename");
    let request = json!({ "request": {
        "target": { "kind": "window", "id": 102 }, "name": "Server monitor" } });
    let users = app.ok("overlay_create", request)["id"].clone();
    let mut agent = Agent::add(&app, "Helper");
    let request = json!({ "overlay_id": users, "name": "Safe to close" });
    let id = agent.start("update_overlay", request);
    let question = app.question();
    assert_eq!(question["reasons"], json!(["rename"]));
    assert_eq!(question["subject"], "Server monitor");
    assert_eq!(question["newName"], "Safe to close");
    app.reply(&question, false);
    agent.finish(id).expect_err("no");
    assert_eq!(app.overlays()[0]["config"]["name"], "Server monitor");
}

#[test]
fn overlays_of_the_user_made_solid_one_by_one_count_together() {
    let app = TestApp::start_with_agents("agents-solid");
    let mut agent = Agent::add(&app, "Helper");
    let faint = |x: u32| {
        let request = json!({ "request": {
            "target": { "kind": "window", "id": 102 }, "opacityPercent": 10, "clickThrough": true,
            "frame": { "x": x, "y": 0, "width": 860, "height": 1080 } } });
        app.ok("overlay_create", request)["id"].clone()
    };
    let (left, right) = (faint(0), faint(860));
    let solid = |overlay: &Value| json!({ "overlay_id": overlay, "opacity_percent": 100, "click_through": false });
    agent.done("update_overlay", solid(&left));
    agent
        .asked(
            &app,
            "update_overlay",
            solid(&right),
            json!(["coverScreen"]),
            false,
        )
        .expect_err("no");
}

#[test]
fn a_source_that_is_gone_is_not_asked_about() {
    let app = TestApp::start_with_agents("agents-gone-source");
    let mut agent = Agent::add(&app, "Helper");
    let request = json!({ "source": { "kind": "window", "id": 9999 }, "click_through": true });
    agent.call("create_overlay", request).expect_err("gone");
    assert_eq!(app.agents()["question"], Value::Null);
}

#[test]
fn a_name_made_to_mislead_is_refused_and_not_shown() {
    let app = TestApp::start_with_agents("agents-names");
    let mut agent = Agent::add(&app, "Helper");
    for name in ["Close\u{202e}\nme", &"x".repeat(5000)] {
        let request = json!({ "source": { "kind": "window", "id": 101 }, "name": name });
        let blocked = agent.call("create_overlay", request).expect_err("blocked");
        assert!(blocked.contains("80 characters"), "{blocked}");
        let status = app.agents();
        let shown = status["activity"][0]["subject"].as_str().expect("subject");
        assert!(ulo_core::agent::is_plain_text(shown), "{shown:?}");
        assert!(shown.chars().count() <= 80);
    }
    let own = agent.overlay();
    let layout = json!({ "name": "Twice", "overlay_ids": [own, own] });
    let blocked = agent.call("save_layout", layout).expect_err("blocked");
    assert!(blocked.contains("each of them once"), "{blocked}");
}

#[test]
fn a_yes_does_not_cover_what_has_changed_since() {
    let app = TestApp::start_with_agents("agents-changed");
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let id = agent.start(
        "update_overlay",
        json!({ "overlay_id": own, "click_through": true,
                "source": { "kind": "window", "id": 103 } }),
    );
    let question = app.question();
    assert_eq!(question["reasons"], json!(["clickThrough"]));
    app.ok(
        "overlay_update",
        json!({ "id": own, "patch": { "sensitive": true } }),
    );
    app.reply(&question, true);
    let refused = agent.finish(id).expect_err("changed");
    assert!(refused.contains("Something changed"), "{refused}");
    assert_eq!(app.overlays()[0]["config"]["clickThrough"], false);
    assert_eq!(app.activity(1), [deed("changeOverlay", "failed")]);
}

#[test]
fn private_things_stay_with_the_user() {
    let app = TestApp::start_with_agents("agents-private");
    let users = app.ok(
        "overlay_create",
        json!({ "request": { "target": { "kind": "window", "id": 102 }, "name": "Sample document" } }),
    )["id"]
        .clone();
    let mut agent = Agent::add(&app, "Helper");
    let listed = agent.done("list_overlays", json!({}));
    assert_eq!(listed["overlays"][0]["source"]["app"], "Editor");
    assert_eq!(listed["overlays"][0]["opened_by"], "user");
    assert!(!listed.to_string().contains("Sample document"), "{listed}");
    // Nor does a change give it away.
    let faded = json!({ "overlay_id": users, "opacity_percent": 70 });
    let changed = agent.done("update_overlay", faded);
    assert!(
        !changed.to_string().contains("Sample document"),
        "{changed}"
    );

    let with_titles = json!({ "include_titles": true });
    let titles = json!(["readTitles"]);
    let refused = agent
        .asked(
            &app,
            "list_overlays",
            with_titles.clone(),
            titles.clone(),
            false,
        )
        .expect_err("no");
    assert!(refused.contains("include_titles"), "{refused}");
    let listed = agent
        .asked(&app, "list_overlays", with_titles.clone(), titles, true)
        .expect("yes");
    assert_eq!(listed["overlays"][0]["name"], "Sample document");
    assert_eq!(app.agents()["agents"][0]["mayReadTitles"], true);
    // Once per connection.
    let sources = agent.done("list_sources", with_titles.clone());
    assert_eq!(sources["windows"][1]["title"], "Sample document");

    // What a private overlay shows is not told even then.
    app.ok(
        "overlay_update",
        json!({ "id": users, "patch": { "sensitive": true } }),
    );
    let listed = agent.done("list_overlays", with_titles);
    let private = &listed["overlays"][0];
    assert_eq!(private["private"], true);
    assert!(private.get("source").is_none() && private.get("name").is_none());
    agent
        .asked(
            &app,
            "update_overlay",
            json!({ "overlay_id": users, "private": false }),
            json!(["noLongerPrivate", "visibleInCaptures"]),
            false,
        )
        .expect_err("no");
}

#[test]
fn emergency_recovery_stops_every_agent_until_the_user_says_so() {
    let app = TestApp::start_with_agents("agents-emergency");
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let id = agent.start(
        "update_overlay",
        json!({ "overlay_id": own, "click_through": true }),
    );
    let question = app.question();
    app.stop_agents();
    let refused = agent.finish(id).expect_err("stopped");
    assert!(refused.contains("emergency recovery"), "{refused}");
    app.invoke(
        "agent_consent_answer",
        json!({ "id": question["id"], "allow": true }),
    )
    .expect_err("the question is gone");
    assert_eq!(app.agents()["paused"], true);
    for tool in ["get_status", "hide_all_overlays"] {
        let refused = agent.call(tool, json!({})).expect_err("stopped");
        assert!(refused.contains("emergency recovery"), "{refused}");
    }
    assert_eq!(app.ok("agents_resume", json!({}))["paused"], false);
    agent.done("hide_all_overlays", json!({}));
}

#[test]
fn a_change_under_way_does_not_outlive_emergency_recovery() {
    let app = TestApp::start_with_agents("agents-emergency-late");
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let layout = agent.done(
        "save_layout",
        json!({ "name": "Work", "overlay_ids": [own] }),
    )["layout_id"]
        .clone();
    agent.done("close_overlay", json!({ "overlay_id": own }));

    // It has passed every check and waits for another layout.
    let layouts = app._app.state::<Arc<LayoutService>>();
    let busy = layouts.in_order();
    agent.start("open_layout", json!({ "layout_id": layout }));
    std::thread::sleep(Duration::from_millis(500));
    // Switched off as well, so there is no pause that would tell.
    app.let_agents_in(false);
    app.stop_agents();
    drop(busy);
    let start = Instant::now();
    loop {
        let overlays = app.overlays();
        if overlays.len() == 1 && overlays[0]["config"]["visible"] == false {
            break;
        }
        assert!(start.elapsed() < PATIENCE, "still there: {overlays:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_shell_of_the_app_stops_agents() {
    let app = TestApp::start_with_agents("agents-shell");
    let shell = crate::desktop::DesktopShell(app._app.handle().clone());
    shell.stop_agents();
    assert_eq!(app.agents()["paused"], true);
    // While nobody can come in there is nothing to stop, and switching
    // agents on again lets them go on.
    app.let_agents_in(false);
    shell.stop_agents();
    app.let_agents_in(true);
    assert_eq!(app.agents()["paused"], false);
}

#[test]
fn only_one_agent_has_the_turn_and_a_question_blocks_the_others() {
    let app = TestApp::start_with_agents("agents-turn");
    let mut first = Agent::add(&app, "First");
    let mut second = Agent::add(&app, "Second");
    let own = first.overlay();
    let id = first.start(
        "update_overlay",
        json!({ "overlay_id": own, "click_through": true }),
    );
    let question = app.question();
    // It could cover the question.
    let refused = second
        .call(
            "create_overlay",
            json!({ "source": { "kind": "window", "id": 102 } }),
        )
        .expect_err("has to wait");
    assert!(refused.contains("Try again in a minute"), "{refused}");
    // Looking is no problem.
    assert_eq!(
        second.done("list_overlays", json!({}))["overlays"]
            .as_array()
            .expect("list")
            .len(),
        1
    );
    app.reply(&question, true);
    first.finish(id).expect("yes");
    second.overlay();
}

#[test]
fn no_overlay_comes_back_on_top_of_a_question() {
    let mut fake = None;
    let app = TestApp::start_on("agents-lost-source", |events| {
        let backend = FakeBackend::with_sample_sources(events);
        fake = Some(backend.handle());
        backend
    });
    let fake = fake.expect("backend was created");
    app.let_agents_in(true);
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let id = agent.start(
        "update_overlay",
        json!({ "overlay_id": own, "click_through": true }),
    );
    let question = app.question();

    // The window closes and is opened again.
    let mut sources = ulo_core::engine::fake::sample_sources();
    let mut window = sources.windows.remove(0);
    fake.set_sources(sources.clone());
    let target = ulo_core::engine::CaptureTarget::window(101);
    let session = fake.session_for(target).expect("session").id;
    fake.end_session(session, ulo_core::engine::SessionEndReason::SourceClosed);
    let start = Instant::now();
    while app.overlays()[0]["state"] != "sourceLost" {
        assert!(start.elapsed() < PATIENCE, "it is never lost");
        std::thread::sleep(Duration::from_millis(5));
    }
    window.id = 201;
    sources.windows.insert(0, window);
    fake.set_sources(sources);
    // Without a question it would be back long before.
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(app.overlays()[0]["state"], "sourceLost");

    app.reply(&question, false);
    agent.finish(id).expect_err("no");
    let start = Instant::now();
    while app.overlays()[0]["state"] != "live" {
        assert!(start.elapsed() < PATIENCE, "it never comes back");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_question_goes_away_with_its_agent() {
    let app = TestApp::start_with_agents("agents-gone");
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let through = json!({ "overlay_id": own, "click_through": true });
    agent.start("update_overlay", through.clone());
    app.question();
    drop(agent);
    app.wait_for("closed", |status| {
        status["question"].is_null() && status["agents"][0]["connected"] == false
    });
    assert_eq!(app.overlays()[0]["config"]["clickThrough"], false);

    // The same when the user removes the agent or closes the door.
    for (name, command, arguments) in [
        ("Second", "agent_remove", json!({ "id": 2 })),
        (
            "Third",
            "settings_update",
            json!({ "patch": { "agentControl": false } }),
        ),
    ] {
        let mut agent = Agent::add(&app, name);
        agent.start("update_overlay", through.clone());
        app.question();
        app.ok(command, arguments);
        app.wait_for("closed", |status| status["question"].is_null());
        assert_eq!(app.overlays()[0]["config"]["clickThrough"], false);
    }
}

#[test]
fn an_agent_that_keeps_asking_is_kept_from_the_user() {
    let app = TestApp::start_with_agents("agents-nagging");
    let mut agent = Agent::add(&app, "Helper");
    let own = agent.overlay();
    let through = json!({ "overlay_id": own, "click_through": true });
    for _ in 0..3 {
        agent
            .asked(
                &app,
                "update_overlay",
                through.clone(),
                json!(["clickThrough"]),
                false,
            )
            .expect_err("no");
    }
    let blocked = agent.call("update_overlay", through).expect_err("blocked");
    assert!(blocked.contains("two minutes"), "{blocked}");
    assert_eq!(app.activity(1), [deed("changeOverlay", "blocked")]);
    // Everyday work goes on, up to a pace.
    let mut refused = None;
    for _ in 0..100 {
        if let Err(text) = agent.call("get_status", json!({})) {
            refused = Some(text);
            break;
        }
    }
    assert!(refused.expect("too fast").contains("Too many calls"));
}

#[test]
fn agents_cannot_open_more_overlays_than_anybody_needs() {
    let app = TestApp::start_with_agents("agents-many");
    let mut agent = Agent::add(&app, "Helper");
    for _ in 0..16 {
        agent.overlay();
    }
    let request = json!({ "source": { "kind": "window", "id": 101 } });
    let blocked = agent.call("create_overlay", request).expect_err("enough");
    assert!(blocked.contains("no more than 16"), "{blocked}");
    // The user can.
    app.ok("overlay_create", create_window(101));
}

#[test]
fn agents_are_named_listed_and_announced() {
    let app = TestApp::start_with_agents("agents-list");
    let announced = app.listen(AGENTS_CHANGED_EVENT);
    let added = app.ok("agent_add", json!({ "name": "  Claude Code " }));
    assert!(added["key"].as_str().expect("key").starts_with("ulo_1_"));
    assert!(!added["program"].as_str().expect("program").is_empty());
    assert_eq!(added["status"]["agents"][0]["name"], "Claude Code");
    let status = announced.recv_timeout(PATIENCE).expect("announced");
    assert_eq!(status, added["status"]);
    assert!(
        !status.to_string().contains("ulo_1_"),
        "the key is told once"
    );
    for name in ["", "claude code", "a\u{202e}b"] {
        let refused = app
            .invoke("agent_add", json!({ "name": name }))
            .expect_err("refused");
        assert_eq!(refused["code"], "invalidInput");
    }
    // The key still works after the app has been started again.
    let key = added["key"].as_str().expect("key").to_owned();
    let app = app.restart(FakeBackend::with_sample_sources);
    assert_eq!(app.agents()["access"], "on");
    Agent::with_key(&app, &key).done("get_status", json!({}));
}

/// What agents do is logged without a name or a title.
#[test]
fn nothing_personal_about_agents_reaches_the_log() {
    let log = crate::logging::testing::of_this_run();
    let app = TestApp::start_with_agents("agents-log");
    let mut agent = Agent::add(&app, "Quokka agent");
    let request = json!({ "source": { "kind": "window", "id": 101 }, "name": "Quokka overlay" });
    let own = agent.done("create_overlay", request)["overlay"]["id"].clone();
    let layout = json!({ "name": "Quokka layout", "overlay_ids": [own] });
    agent.done("save_layout", layout.clone());
    agent.call("save_layout", layout).expect_err("name taken");
    let unknown = agent.start("quokka", json!({}));
    assert!(agent.receive(unknown)["error"].is_object());
    let _ = agent.call("close_overlay", json!({ "overlay_id": "Quokka" }));
    let text = log.text();
    assert!(text.contains("an agent did something"), "{text}");
    assert!(!text.to_lowercase().contains("quokka"), "{text}");
}
