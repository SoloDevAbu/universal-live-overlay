//! Helper and app together, over a real channel, spoken to as an agent does.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};

use crate::key::{Secret, Verifier};
use crate::{Agents, Cancel, CancellationToken, Reply, Server, serve_helper};

pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ulo-agent-{}-{number}", std::process::id()));
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const AGENT: i64 = 4;

/// An app with one agent. `delete_layout` waits until it is cancelled.
struct App {
    verifier: Verifier,
    log: Mutex<Vec<String>>,
    wake: Condvar,
    closers: Mutex<Vec<CancellationToken>>,
    connections: AtomicU64,
}

impl App {
    fn note(&self, what: impl Into<String>) {
        self.log.lock().expect("log").push(what.into());
        self.wake.notify_all();
    }

    fn wait_for(&self, what: &str) {
        let log = self.log.lock().expect("log");
        let (_log, result) = self
            .wake
            .wait_timeout_while(log, Duration::from_secs(10), |log| {
                !log.iter().any(|entry| entry == what)
            })
            .expect("log");
        assert!(!result.timed_out(), "no {what}");
    }
}

impl Agents for App {
    fn verifier(&self, agent: i64) -> Option<Verifier> {
        (agent == AGENT).then_some(self.verifier)
    }

    fn opened(&self, _agent: i64, closer: CancellationToken) -> Option<u64> {
        self.closers.lock().expect("closers").push(closer);
        self.note("opened");
        Some(self.connections.fetch_add(1, Ordering::Relaxed))
    }

    fn call(&self, connection: u64, tool: &str, arguments: Value, cancel: &Cancel) -> Reply {
        if tool == "delete_layout" {
            self.note("waiting");
            let log = self.log.lock().expect("log");
            let _woken = self
                .wake
                .wait_while(log, |_| !cancel.is_cancelled())
                .expect("log");
            drop(_woken);
            self.note("gave up");
            return Reply::failed("nobody answered");
        }
        if tool == "hide_all_overlays" {
            panic!("a call that goes wrong");
        }
        Reply::done(json!({ "connection": connection, "tool": tool, "arguments": arguments }))
    }

    fn cancelled(&self) {
        let _log = self.log.lock().expect("log");
        self.wake.notify_all();
    }

    fn closed(&self, _connection: u64) {
        self.note("closed");
    }
}

struct World {
    dir: TempDir,
    app: Arc<App>,
    key: String,
}

impl World {
    fn new() -> Self {
        let secret = Secret::new().expect("random");
        Self {
            dir: TempDir::new(),
            app: Arc::new(App {
                verifier: secret.verifier(),
                log: Mutex::default(),
                wake: Condvar::new(),
                closers: Mutex::default(),
                connections: AtomicU64::new(0),
            }),
            key: secret.key_for(AGENT),
        }
    }

    fn start(&self) -> Server {
        Server::start(self.dir.path().to_owned(), self.app.clone()).expect("start")
    }

    async fn agent(&self, key: Option<&str>) -> Agent {
        let (near, far) = tokio::io::duplex(1 << 16);
        let (input, output) = tokio::io::split(far);
        let (dir, key) = (self.dir.path().to_owned(), key.map(str::to_owned));
        tokio::spawn(
            async move { serve_helper(dir, key.as_deref(), "1.2.3", input, output).await },
        );
        let (read, write) = tokio::io::split(near);
        let mut agent = Agent {
            read: BufReader::new(read).lines(),
            write,
        };
        agent
            .send(json!({ "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "1" },
            }}))
            .await;
        let hello = agent.receive().await;
        assert_eq!(
            hello["result"]["serverInfo"]["name"],
            "universal-live-overlay"
        );
        assert!(hello["result"]["instructions"].is_string());
        agent
            .send(json!({ "method": "notifications/initialized" }))
            .await;
        agent
    }
}

/// Speaks MCP by hand, as any agent might.
struct Agent {
    read: Lines<BufReader<tokio::io::ReadHalf<DuplexStream>>>,
    write: tokio::io::WriteHalf<DuplexStream>,
}

impl Agent {
    async fn send(&mut self, mut message: Value) {
        message["jsonrpc"] = json!("2.0");
        let line = format!("{message}\n");
        self.write.write_all(line.as_bytes()).await.expect("send");
    }

    async fn receive(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(20), self.read.next_line())
            .await
            .expect("an answer in time")
            .expect("read")
            .expect("open");
        serde_json::from_str(&line).expect("JSON")
    }

    async fn start(&mut self, id: u32, tool: &str, arguments: Value) {
        self.send(json!({ "id": id, "method": "tools/call", "params": {
            "name": tool, "arguments": arguments,
        }}))
        .await;
    }

    /// Calls a tool and gives back what came of it, or why nothing did.
    async fn call(&mut self, tool: &str) -> Result<Value, String> {
        self.start(5, tool, json!({ "layout_id": 1 })).await;
        let answer = self.receive().await;
        assert_eq!(answer["id"], 5, "{answer}");
        let result = &answer["result"];
        if result["isError"] == true {
            Err(result["content"][0]["text"]
                .as_str()
                .expect("text")
                .to_owned())
        } else {
            Ok(result["structuredContent"].clone())
        }
    }
}

#[tokio::test]
async fn an_agent_lists_the_tools_and_calls_one() {
    let world = World::new();
    let _server = world.start();
    let mut agent = world.agent(Some(&world.key)).await;
    agent.send(json!({ "id": 1, "method": "tools/list" })).await;
    let tools = agent.receive().await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"create_overlay") && names.contains(&"delete_layout"));

    assert_eq!(
        agent.call("get_status").await,
        Ok(json!({ "connection": 0, "tool": "get_status", "arguments": { "layout_id": 1 } }))
    );
    // The same connection serves the next call.
    assert_eq!(
        agent.call("list_layouts").await.expect("done")["connection"],
        0
    );
    agent.start(6, "quit_the_app", json!({})).await;
    assert!(agent.receive().await["error"].is_object());
}

#[tokio::test]
async fn whoever_has_no_valid_key_is_not_let_in() {
    let world = World::new();
    let _server = world.start();
    let wrong_secret = Secret::new().expect("random").key_for(AGENT);
    let wrong_agent = world.key.replace("ulo_4_", "ulo_5_");
    for (key, text) in [
        (None, "has no key"),
        (Some("ulo_4_nonsense"), "has no key"),
        (Some(wrong_agent.as_str()), "does not accept this key"),
        // The app is the first to prove something, and it cannot.
        (Some(wrong_secret.as_str()), "does not know this key"),
    ] {
        let mut agent = world.agent(key).await;
        let refused = agent.call("get_status").await.expect_err("refused");
        assert!(refused.contains(text), "{refused}");
    }
    assert!(world.app.log.lock().expect("log").is_empty());
}

#[tokio::test]
async fn a_liar_gets_no_further_than_the_handshake() {
    use crate::endpoint::connect;
    use crate::wire::{Bytes32, FromApp, FromHelper, PROTOCOL, Receiver, Refusal, send};

    let world = World::new();
    let _server = world.start();
    let hello = |protocol| FromHelper::Hello {
        protocol,
        agent: AGENT,
        nonce: Bytes32([1; 32]),
    };
    // Gives the app its own proof back.
    let (read, mut write) = tokio::io::split(connect(world.dir.path()).await.expect("connect"));
    let mut receiver = Receiver::new(BufReader::new(read), 1000);
    send(&mut write, &hello(PROTOCOL)).await.expect("hello");
    let Some(FromApp::Challenge { proof, .. }) = receiver.receive().await.expect("read") else {
        panic!("no challenge");
    };
    send(&mut write, &FromHelper::Proof { proof })
        .await
        .expect("proof");
    assert!(matches!(
        receiver.receive().await,
        Ok(Some(FromApp::Refused {
            reason: Refusal::Key
        }))
    ));

    // Skips it.
    for (first, refusal) in [
        (
            FromHelper::Call {
                id: 1,
                tool: "get_status".into(),
                arguments: json!({}),
            },
            None,
        ),
        (hello(PROTOCOL + 1), Some(Refusal::Protocol)),
    ] {
        let (read, mut write) = tokio::io::split(connect(world.dir.path()).await.expect("connect"));
        let mut receiver = Receiver::new(BufReader::new(read), 1000);
        send(&mut write, &first).await.expect("send");
        let answer = receiver.receive::<FromApp>().await;
        match refusal {
            Some(expected) => assert!(
                matches!(answer, Ok(Some(FromApp::Refused { reason })) if reason == expected)
            ),
            None => assert!(matches!(answer, Ok(None) | Err(_))),
        }
    }
    assert!(world.app.log.lock().expect("log").is_empty());
}

#[tokio::test]
async fn a_call_nobody_waits_for_any_more_is_given_up() {
    let world = World::new();
    let _server = world.start();
    let mut agent = world.agent(Some(&world.key)).await;
    agent.start(7, "delete_layout", json!({})).await;
    let app = world.app.clone();
    tokio::task::spawn_blocking(move || app.wait_for("waiting"))
        .await
        .expect("waiting");
    agent
        .send(json!({ "method": "notifications/cancelled", "params": { "requestId": 7 } }))
        .await;
    let app = world.app.clone();
    tokio::task::spawn_blocking(move || app.wait_for("gave up"))
        .await
        .expect("gave up");
    // The connection goes on.
    loop {
        // Whether a cancelled call is still answered is up to the library.
        agent.start(8, "get_status", json!({})).await;
        if agent.receive().await["id"] == 8 {
            break;
        }
    }
}

#[tokio::test]
async fn too_many_calls_at_once_are_refused_and_end_nothing() {
    let world = World::new();
    let _server = world.start();
    let mut agent = world.agent(Some(&world.key)).await;
    agent.start(100, "delete_layout", json!({})).await;
    let app = world.app.clone();
    tokio::task::spawn_blocking(move || app.wait_for("waiting"))
        .await
        .expect("waiting");
    for id in 0..33 {
        agent.start(200 + id, "get_status", json!({})).await;
    }
    let refused = agent.receive().await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("at once"), "{refused}");
    agent
        .send(json!({ "method": "notifications/cancelled", "params": { "requestId": 100 } }))
        .await;
    // All the others are answered.
    let mut done = 0;
    while done < 32 {
        let answer = agent.receive().await;
        if answer["id"] != 100 {
            assert!(answer["result"]["isError"] != true, "{answer}");
            done += 1;
        }
    }
}

#[tokio::test]
async fn an_agent_that_goes_away_leaves_no_question_open() {
    let world = World::new();
    let _server = world.start();
    let mut agent = world.agent(Some(&world.key)).await;
    agent.start(7, "delete_layout", json!({})).await;
    let app = world.app.clone();
    tokio::task::spawn_blocking(move || {
        app.wait_for("waiting");
        drop(agent);
        app.wait_for("gave up");
        app.wait_for("closed");
    })
    .await
    .expect("closed");
}

#[tokio::test]
async fn the_app_can_end_one_connection_or_all_of_them() {
    let world = World::new();
    let server = world.start();
    let mut agent = world.agent(Some(&world.key)).await;
    agent.call("get_status").await.expect("let in");
    for closer in world.app.closers.lock().expect("closers").drain(..) {
        closer.cancel();
    }
    let app = world.app.clone();
    tokio::task::spawn_blocking(move || app.wait_for("closed"))
        .await
        .expect("closed");
    // The next call connects again, where the app would now say no.
    let mut again = agent.call("get_status").await;
    if again.is_err() {
        again = agent.call("get_status").await;
    }
    assert_eq!(again.expect("let in again")["connection"], 1);

    // Even while a call is at work.
    agent.start(9, "delete_layout", json!({})).await;
    let app = world.app.clone();
    tokio::task::spawn_blocking(move || {
        app.wait_for("waiting");
        drop(server);
        app.wait_for("gave up");
    })
    .await
    .expect("stopped");
    let answer = agent.receive().await;
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    let refused = agent.call("get_status").await.expect_err("switched off");
    assert!(refused.contains("not running"), "{refused}");

    // And on again, without a new start of the agent.
    let _server = world.start();
    agent.call("get_status").await.expect("let in");
}

#[tokio::test]
async fn a_call_that_goes_wrong_ends_nothing() {
    let world = World::new();
    let _server = world.start();
    let mut agent = world.agent(Some(&world.key)).await;
    let failed = agent.call("hide_all_overlays").await.expect_err("panicked");
    assert!(failed.contains("went wrong"), "{failed}");
    agent.call("get_status").await.expect("still there");
}

#[tokio::test]
async fn only_so_many_agents_are_let_in() {
    let world = World::new();
    let _server = world.start();
    let mut agents = Vec::new();
    for _ in 0..8 {
        let mut agent = world.agent(Some(&world.key)).await;
        agent.call("get_status").await.expect("let in");
        agents.push(agent);
    }
    let mut one_more = world.agent(Some(&world.key)).await;
    let refused = one_more.call("get_status").await.expect_err("full");
    assert!(refused.contains("Too many"), "{refused}");
}
