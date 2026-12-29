//! The app's side of the channel: lets helpers in that can prove they have a
//! key, and passes their calls on.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use interprocess::local_socket::tokio::Stream;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, BufReader, ReadHalf, WriteHalf};
use tokio::sync::Semaphore;
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::endpoint::Endpoint;
use crate::key::{self, Nonces, Side, Verifier};
use crate::wire::{
    Bytes32, FromApp, FromHelper, MAX_CALL_BYTES, PROTOCOL, Receiver, Refusal, Reply, send,
};

/// Most helpers at the same time, those that have not proven anything yet
/// included.
const MAX_CONNECTIONS: usize = 8;
/// Most calls of one helper that wait for their turn.
const MAX_WAITING: usize = 32;
const TOO_MANY: &str = "Too many calls at once. Wait for some answers first.";
/// How long a helper may take to prove that it has a key, and to take what
/// it is sent.
const PATIENCE: Duration = Duration::from_secs(5);
/// Pause after the system could not take a connection.
const ACCEPT_PAUSE: Duration = Duration::from_millis(500);

/// Whether the agent still waits for a call.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What the server needs from the app. Called on threads of its own, so
/// everything here may take its time.
pub trait Agents: Send + Sync + 'static {
    /// What the agent's key is recognised by. `None` when there is no such
    /// agent.
    fn verifier(&self, agent: i64) -> Option<Verifier>;
    /// The agent has proven who it is. `closer` ends this connection. Returns
    /// the number of the connection for the calls below, or `None` when the
    /// agent is not to be let in after all.
    fn opened(&self, agent: i64, closer: CancellationToken) -> Option<u64>;
    /// Does what the agent wants. The calls of one connection come one after
    /// the other.
    fn call(&self, connection: u64, tool: &str, arguments: Value, cancel: &Cancel) -> Reply;
    /// At least one [`Cancel`] has changed: whoever waits looks at theirs.
    fn cancelled(&self);
    fn closed(&self, connection: u64);
}

/// Lets agents in for as long as it exists.
#[derive(Debug)]
pub struct Server {
    stop: CancellationToken,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Opens the channel in the app's data folder and starts a thread that
    /// serves it. The thread sleeps until an agent wants something.
    pub fn start(data_dir: PathBuf, agents: Arc<dyn Agents>) -> io::Result<Self> {
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let (ready, is_ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("ulo-agents".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                runtime.block_on(async {
                    match Endpoint::open(&data_dir) {
                        Ok(endpoint) => {
                            let _ = ready.send(Ok(()));
                            serve(endpoint, agents, stopped).await;
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                        }
                    }
                });
                // A call that is still at work ends by itself.
                runtime.shutdown_background();
            })?;
        let mut server = Self {
            stop,
            thread: Some(thread),
        };
        match is_ready.recv() {
            Ok(Ok(())) => Ok(server),
            Ok(Err(error)) => {
                server.join();
                Err(error)
            }
            Err(_) => Err(io::Error::other("the thread for agents has ended")),
        }
    }

    fn join(&mut self) {
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the thread for agents ended badly");
        }
    }
}

/// Closes every connection. A call that is at work is not waited for.
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        self.join();
    }
}

async fn serve(endpoint: Endpoint, agents: Arc<dyn Agents>, stop: CancellationToken) {
    let places = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut connections = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => break,
            accepted = endpoint.accept() => accepted,
            // Or the results of ended connections would add up.
            Some(_) = connections.join_next() => continue,
        };
        let mut stream = match accepted {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not take a connection of an agent");
                tokio::select! {
                    () = stop.cancelled() => break,
                    () = tokio::time::sleep(ACCEPT_PAUSE) => continue,
                }
            }
        };
        let agents = agents.clone();
        let closer = stop.child_token();
        match places.clone().try_acquire_owned() {
            Ok(place) => {
                connections.spawn(async move {
                    connection(stream, agents, closer).await;
                    drop(place);
                });
            }
            Err(_) => {
                connections.spawn(async move {
                    let reason = Refusal::Busy;
                    let _ =
                        timeout(PATIENCE, send(&mut stream, &FromApp::Refused { reason })).await;
                });
            }
        }
    }
    drop(endpoint);
    // Each connection still tells the app that it is closed.
    while connections.join_next().await.is_some() {}
}

/// Runs something of the app's on a thread that may wait. `None` when it
/// panicked.
async fn on_worker<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    spawn_blocking(work).await.ok()
}

async fn connection(stream: Stream, agents: Arc<dyn Agents>, closer: CancellationToken) {
    let (read, mut write) = tokio::io::split(stream);
    let mut receiver = Receiver::new(BufReader::new(read), MAX_CALL_BYTES);
    let hello = tokio::select! {
        () = closer.cancelled() => return,
        hello = timeout(PATIENCE, shake_hands(&mut receiver, &mut write, &agents)) => hello,
    };
    let Ok(Ok(agent)) = hello else {
        tracing::info!("a connection for agents did not prove that it has a key");
        return;
    };
    let opened = {
        let (agents, closer) = (agents.clone(), closer.clone());
        on_worker(move || agents.opened(agent, closer)).await
    };
    let Some(Some(number)) = opened else {
        let reason = Refusal::Key;
        let _ = timeout(PATIENCE, send(&mut write, &FromApp::Refused { reason })).await;
        return;
    };
    let welcome = timeout(PATIENCE, send(&mut write, &FromApp::Welcome)).await;
    if matches!(welcome, Ok(Ok(()))) {
        let calls = Calls::new(number, agents.clone());
        tokio::select! {
            () = closer.cancelled() => {}
            _ = calls.serve(&mut receiver, &mut write) => {}
        }
    }
    on_worker(move || agents.closed(number)).await;
}

fn protocol_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unexpected message")
}

/// Finds out who is there. See [`crate::key`].
async fn shake_hands<R, W>(
    receiver: &mut Receiver<BufReader<R>>,
    write: &mut W,
    agents: &Arc<dyn Agents>,
) -> io::Result<i64>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let Some(FromHelper::Hello {
        protocol,
        agent,
        nonce,
    }) = receiver.receive().await?
    else {
        return Err(protocol_error());
    };
    let refuse = async |write: &mut W, reason| {
        send(write, &FromApp::Refused { reason }).await?;
        Err(io::ErrorKind::PermissionDenied.into())
    };
    if protocol != PROTOCOL {
        return refuse(write, Refusal::Protocol).await;
    }
    let known = agents.clone();
    let Some(Some(verifier)) = on_worker(move || known.verifier(agent)).await else {
        return refuse(write, Refusal::Key).await;
    };
    let nonces = Nonces {
        helper: nonce.0,
        app: key::random().map_err(io::Error::other)?,
    };
    let challenge = FromApp::Challenge {
        nonce: Bytes32(nonces.app),
        proof: Bytes32(nonces.proof(&verifier, Side::App)),
    };
    send(write, &challenge).await?;
    match receiver.receive().await? {
        Some(FromHelper::Proof { proof })
            if nonces.is_proven(&verifier, Side::Helper, &proof.0) =>
        {
            Ok(agent)
        }
        Some(FromHelper::Proof { .. }) => refuse(write, Refusal::Key).await,
        _ => Err(protocol_error()),
    }
}

struct Call {
    id: u64,
    tool: String,
    arguments: Value,
    cancel: Cancel,
}

/// The calls of one connection. Whatever ends it, the agent no longer waits
/// for any of them.
struct Calls {
    connection: u64,
    agents: Arc<dyn Agents>,
    waiting: VecDeque<Call>,
    /// The one at work.
    current: Option<(u64, Cancel)>,
}

impl Drop for Calls {
    fn drop(&mut self) {
        if let Some((_, cancel)) = &self.current {
            cancel.cancel();
            // Only wakes somebody up; it does not wait for anything.
            self.agents.cancelled();
        }
    }
}

impl Calls {
    fn new(connection: u64, agents: Arc<dyn Agents>) -> Self {
        Self {
            connection,
            agents,
            waiting: VecDeque::new(),
            current: None,
        }
    }

    async fn serve(
        mut self,
        receiver: &mut Receiver<BufReader<ReadHalf<Stream>>>,
        write: &mut WriteHalf<Stream>,
    ) -> io::Result<()> {
        let mut work = JoinSet::new();
        loop {
            if self.current.is_none()
                && let Some(call) = self.waiting.pop_front()
            {
                self.current = Some((call.id, call.cancel.clone()));
                let (agents, connection) = (self.agents.clone(), self.connection);
                work.spawn_blocking(move || {
                    agents.call(connection, &call.tool, call.arguments, &call.cancel)
                });
            }
            tokio::select! {
                message = receiver.receive() => match message? {
                    None => return Ok(()),
                    Some(FromHelper::Call { id, tool, arguments }) => {
                        if self.waiting.len() >= MAX_WAITING {
                            let reply = Reply::failed(TOO_MANY);
                            timeout(PATIENCE, send(write, &FromApp::Reply { id, reply })).await??;
                            continue;
                        }
                        self.waiting.push_back(Call {
                            id,
                            tool,
                            arguments,
                            cancel: Cancel::default(),
                        });
                    }
                    Some(FromHelper::Cancel { id }) => self.cancel(id),
                    Some(FromHelper::Hello { .. } | FromHelper::Proof { .. }) => {
                        return Err(protocol_error());
                    }
                },
                Some(result) = work.join_next() => {
                    let reply = result.unwrap_or_else(|_| {
                        Reply::failed("Something went wrong in the app.")
                    });
                    if let Some((id, _)) = self.current.take() {
                        timeout(PATIENCE, send(write, &FromApp::Reply { id, reply })).await??;
                    }
                }
            }
        }
    }

    fn cancel(&mut self, id: u64) {
        self.waiting.retain(|call| call.id != id);
        if let Some((current, cancel)) = &self.current
            && *current == id
        {
            cancel.cancel();
            self.agents.cancelled();
        }
    }
}
