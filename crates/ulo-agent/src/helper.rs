//! The agent's side of the channel: an MCP server on standard input and
//! output that passes calls on to the running app. It holds no rules and
//! knows nothing about overlays.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use interprocess::local_socket::tokio::Stream;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, WriteHalf};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::endpoint::connect;
use crate::key::{self, AgentKey, Nonces, Side};
use crate::tools;
use crate::wire::{
    Bytes32, FromApp, FromHelper, MAX_REPLY_BYTES, PROTOCOL, Receiver, Reply, line, send,
};

/// How long the app may take to let the helper in.
const PATIENCE: Duration = Duration::from_secs(10);

const NO_KEY: &str = "This agent has no key for Universal Live Overlay. The user can add the \
    agent on the app's AI agents screen, which shows how to pass the key on.";
const NOT_RUNNING: &str = "Universal Live Overlay is not running, or the user has not switched \
    on AI agents in it. Ask the user to start the app and open its AI agents screen.";
const NOT_THE_APP: &str = "The program that answered is not Universal Live Overlay, or it does \
    not know this key. The user can add this agent again on the app's AI agents screen.";
const CLOSED: &str = "Universal Live Overlay closed the connection before it answered. The user \
    may have quit the app or switched AI agents off. Check what has happened before you try \
    again.";
const CANCELLED: &str = "The call was cancelled.";

/// Runs the helper until the agent closes it. `key` is the agent's key, as
/// the user passed it on.
pub fn run_helper(data_dir: PathBuf, key: Option<String>, version: &str) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("could not start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(serve_helper(
        data_dir,
        key.as_deref(),
        version,
        tokio::io::stdin(),
        tokio::io::stdout(),
    ));
    // Does not wait for the thread that reads standard input.
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The helper on any two streams, for tests of the app.
pub async fn serve_helper(
    data_dir: PathBuf,
    key: Option<&str>,
    version: &str,
    input: impl AsyncRead + Send + Unpin + 'static,
    output: impl AsyncWrite + Send + Unpin + 'static,
) -> io::Result<()> {
    Helper::new(data_dir, key, version)
        .serve_on(input, output)
        .await
}

#[derive(Debug, Clone)]
struct Helper {
    link: Arc<Link>,
    version: String,
}

impl Helper {
    fn new(data_dir: PathBuf, key: Option<&str>, version: &str) -> Self {
        Self {
            link: Arc::new(Link {
                data_dir,
                key: key.and_then(AgentKey::parse),
                connection: tokio::sync::Mutex::new(None),
                next_call: AtomicU64::new(1),
            }),
            version: version.to_owned(),
        }
    }

    async fn serve_on(
        self,
        input: impl AsyncRead + Send + Unpin + 'static,
        output: impl AsyncWrite + Send + Unpin + 'static,
    ) -> io::Result<()> {
        let running = match self.serve((input, output)).await {
            Ok(running) => running,
            // Started and closed without a word.
            Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => return Ok(()),
            Err(error) => return Err(io::Error::other(error)),
        };
        running
            .waiting()
            .await
            .map(|_| ())
            .map_err(io::Error::other)
    }
}

impl ServerHandler for Helper {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("universal-live-overlay", self.version.clone())
                    .with_title("Universal Live Overlay"),
            )
            .with_instructions(tools::INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::list().to_vec()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::list().iter().find(|tool| tool.name == name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.get_tool(&request.name).is_none() {
            return Err(ErrorData::invalid_params("There is no such tool.", None));
        }
        let arguments = request.arguments.unwrap_or_default().into();
        let reply = self.link.call(&request.name, arguments, &context.ct).await;
        let result = match reply {
            Reply::Done { done } => CallToolResult::structured(done),
            Reply::Failed { failed } => CallToolResult::error(vec![ContentBlock::text(failed)]),
        };
        Ok(result.into())
    }
}

/// The connection to the app. Made with the first call, and again when the
/// app has been started anew since.
#[derive(Debug)]
struct Link {
    data_dir: PathBuf,
    key: Option<AgentKey>,
    connection: tokio::sync::Mutex<Option<Arc<Connection>>>,
    next_call: AtomicU64,
}

#[derive(Debug)]
struct Connection {
    write: tokio::sync::Mutex<WriteHalf<Stream>>,
    /// Who waits for which answer. `None` once there are no more answers.
    waiting: Mutex<Option<HashMap<u64, oneshot::Sender<Reply>>>>,
    /// Reads the answers. Holds the other half of the stream.
    reading: AbortHandle,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reading.abort();
    }
}

impl Link {
    async fn call(&self, tool: &str, arguments: Value, cancelled: &CancellationToken) -> Reply {
        let id = self.next_call.fetch_add(1, Ordering::Relaxed);
        let call = FromHelper::Call {
            id,
            tool: tool.to_owned(),
            arguments,
        };
        let (connection, mut answer) = match self.send(id, &call).await {
            Ok(sent) => sent,
            Err(text) => return Reply::failed(text),
        };
        tokio::select! {
            reply = &mut answer => reply.unwrap_or_else(|_| Reply::failed(CLOSED)),
            () = cancelled.cancelled() => {
                let _ = connection.send(&FromHelper::Cancel { id }).await;
                Reply::failed(CANCELLED)
            }
        }
    }

    /// Sends call `id` and says where its answer will arrive.
    async fn send(
        &self,
        id: u64,
        call: &FromHelper,
    ) -> Result<(Arc<Connection>, oneshot::Receiver<Reply>), String> {
        // The app may have closed the connection since the last call without
        // anybody having noticed. It has not seen this call then.
        for _ in 0..2 {
            let connection = self.connection().await?;
            if let Some(answer) = connection.expect(id) {
                if connection.send(call).await.is_ok() {
                    return Ok((connection, answer));
                }
                connection.forget(id);
            }
            // Not closed: answers to other calls can still be on their way.
            let mut current = self.connection.lock().await;
            if let Some(known) = &*current
                && Arc::ptr_eq(known, &connection)
            {
                *current = None;
            }
        }
        Err(CLOSED.to_owned())
    }

    async fn connection(&self) -> Result<Arc<Connection>, String> {
        let mut current = self.connection.lock().await;
        if let Some(connection) = &*current
            && connection.is_open()
        {
            return Ok(connection.clone());
        }
        *current = None;
        let key = self.key.as_ref().ok_or(NO_KEY)?;
        let connection = timeout(PATIENCE, self.open(key))
            .await
            .map_err(|_| NOT_RUNNING)??;
        *current = Some(connection.clone());
        Ok(connection)
    }

    async fn open(&self, key: &AgentKey) -> Result<Arc<Connection>, String> {
        let stream = connect(&self.data_dir).await.map_err(|_| NOT_RUNNING)?;
        let (read, mut write) = tokio::io::split(stream);
        let mut receiver = Receiver::new(BufReader::new(read), MAX_REPLY_BYTES);
        shake_hands(&mut receiver, &mut write, key).await?;
        Ok(Arc::new_cyclic(|connection: &Weak<Connection>| {
            let connection = connection.clone();
            let reading = tokio::spawn(async move {
                while let Ok(Some(FromApp::Reply { id, reply })) = receiver.receive().await {
                    if let Some(connection) = connection.upgrade() {
                        connection.deliver(id, reply);
                    }
                }
                if let Some(connection) = connection.upgrade() {
                    connection.close();
                }
            });
            Connection {
                write: tokio::sync::Mutex::new(write),
                waiting: Mutex::new(Some(HashMap::new())),
                reading: reading.abort_handle(),
            }
        }))
    }
}

impl Connection {
    fn with_waiting<T>(
        &self,
        work: impl FnOnce(&mut Option<HashMap<u64, oneshot::Sender<Reply>>>) -> T,
    ) -> T {
        work(&mut self.waiting.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn is_open(&self) -> bool {
        self.with_waiting(|waiting| waiting.is_some())
    }

    /// Where the answer to call `id` will arrive.
    fn expect(&self, id: u64) -> Option<oneshot::Receiver<Reply>> {
        let (sender, receiver) = oneshot::channel();
        self.with_waiting(|waiting| waiting.as_mut()?.insert(id, sender).is_none().then_some(()))?;
        Some(receiver)
    }

    fn deliver(&self, id: u64, reply: Reply) {
        let sender = self.with_waiting(|waiting| waiting.as_mut()?.remove(&id));
        if let Some(sender) = sender {
            // Gone when the call was cancelled.
            let _ = sender.send(reply);
        }
    }

    fn forget(&self, id: u64) {
        self.with_waiting(|waiting| waiting.as_mut().map(|waiting| waiting.remove(&id)));
    }

    /// Whoever still waits gets no answer.
    fn close(&self) {
        self.with_waiting(|waiting| *waiting = None);
    }

    /// Fails only when the app cannot have received the whole message.
    async fn send(&self, message: &FromHelper) -> io::Result<()> {
        let line = line(message)?;
        let mut write = self.write.lock().await;
        write.write_all(&line).await?;
        // Whether it has arrived is for the answer to tell.
        let _ = write.flush().await;
        Ok(())
    }
}

/// Finds out whether this is the app, and proves to it who this is. See
/// [`crate::key`].
async fn shake_hands<R, W>(
    receiver: &mut Receiver<BufReader<R>>,
    write: &mut W,
    key: &AgentKey,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let refused = |answer: io::Result<Option<FromApp>>| match answer {
        Ok(Some(FromApp::Refused { reason })) => reason.to_string(),
        _ => NOT_RUNNING.to_owned(),
    };
    let helper = key::random().map_err(|error| error.to_string())?;
    let hello = FromHelper::Hello {
        protocol: PROTOCOL,
        agent: key.agent,
        nonce: Bytes32(helper),
    };
    // It may have refused already, which reading then tells.
    let _ = send(write, &hello).await;
    let (app, proof) = match receiver.receive().await {
        Ok(Some(FromApp::Challenge { nonce, proof })) => (nonce.0, proof.0),
        other => return Err(refused(other)),
    };
    let nonces = Nonces { helper, app };
    let verifier = key.verifier();
    if !nonces.is_proven(&verifier, Side::App, &proof) {
        return Err(NOT_THE_APP.to_owned());
    }
    let proof = Bytes32(nonces.proof(&verifier, Side::Helper));
    let _ = send(write, &FromHelper::Proof { proof }).await;
    match receiver.receive().await {
        Ok(Some(FromApp::Welcome)) => Ok(()),
        other => Err(refused(other)),
    }
}
