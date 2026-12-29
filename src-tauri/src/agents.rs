//! AI agents in the running app: who may come in, what they want, and the
//! questions to the user. How agents reach the app is `ulo_agent`; what they
//! may do is decided in `ulo_core::agent`, and this file carries it out.
//!
//! Three things hold for every change an agent makes:
//!
//! - It has the *turn*: agents change things one after the other, and none
//!   changes anything while the user is asked something. So no agent can
//!   put an overlay over the question of another one, or of its own.
//! - After the user agreed it is judged again, as things are then. If it
//!   would do more than the user agreed to, it does not happen.
//! - Emergency recovery stops all agents before it hides the overlays, and
//!   a change that was already under way when that happened is followed by
//!   another recovery.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use ulo_agent::key::{Secret, Verifier};
use ulo_agent::tools::{self, ToolCall};
use ulo_agent::{Agents, Cancel, CancellationToken, Reply, Server};
use ulo_core::RefreshRate;
use ulo_core::agent::{
    AddedAgent, AgentAccess, AgentAction, AgentActivity, AgentDeed, AgentInfo, AgentLimits,
    AgentOutcome, AgentsStatus, BlockReason, ConsentReason, ConsentRequest, MAX_AGENT_NAME_CHARS,
    MAX_AGENTS, Situation, Verdict, judge, plain_name,
};
use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::{
    CaptureTarget, OverlayId, OverlayInfo, OverlayPatch, PermissionState, SourceList,
};
use ulo_core::ipc::{CommandError, ErrorCode};
use ulo_core::plan::Feature;
use ulo_storage::{Storage, StorageError, StoredAgent};

use crate::layouts::{By, LayoutService};
use crate::licensing::Licensing;
use crate::overlays::OverlayService;
use crate::shortcuts::WithStorage;

/// How many entries the activity list keeps.
const ACTIVITY_KEPT: usize = 100;
/// Longest title or name that is passed on, in characters.
const MAX_TEXT_CHARS: usize = 200;

const STOPPED: &str = "The user has stopped all agents with emergency recovery. They can let them \
    go on on the AI agents screen of the app. Do not try again before they say so.";
const OFF: &str = "The user has switched AI agents off, removed this one, or no longer has a Pro \
    license.";
const SAID_NO: &str = "The user did not allow this. Do not try again or look for another way: \
    tell them what you wanted to do.";
const NO_ANSWER: &str = "The user did not answer in time, so nothing was done. They may be away, \
    or on a Mac in a full-screen app, which hides the question. Tell them what you wanted to do.";
const CHANGED: &str = "Something changed while the user was asked, so nothing was done. Look at \
    the overlays again.";
const ASKING: &str = "The user is being asked about something else that an agent wants to do. \
    Try again in a minute.";
const CANCELLED: &str = "The call was cancelled.";

type Notify<T> = Box<dyn Fn(&T) + Send + Sync>;

/// What the agents need from the rest of the app.
pub struct AgentHooks {
    pub storage: WithStorage,
    /// Tells the frontend.
    pub announce: Notify<AgentsStatus>,
    /// A question to the user is open (`true`), or no longer.
    pub attention: Box<dyn Fn(bool) + Send + Sync>,
    /// These overlays have been hidden together.
    pub hidden: Notify<[OverlayId]>,
    /// How long it stays open.
    pub consent_timeout: Duration,
}

struct Connection {
    agent: i64,
    name: String,
    closer: CancellationToken,
    may_read_titles: bool,
}

struct Question {
    request: ConsentRequest,
    answer: Option<bool>,
}

struct State {
    access: AgentAccess,
    connections: HashMap<u64, Connection>,
    next_connection: u64,
    limits: HashMap<i64, AgentLimits>,
    /// An agent is changing something, or the user is asked whether it may.
    turn_taken: bool,
    question: Option<Question>,
    next_question: u32,
    activity: VecDeque<AgentActivity>,
    next_activity: u32,
    /// Overlays agents opened, with the name an agent gave them, if one did.
    made: HashMap<OverlayId, Option<String>>,
    /// Overlays of the user that an agent has moved or shown.
    placed: HashSet<OverlayId>,
}

pub struct AgentService {
    host: Arc<dyn OverlayService>,
    layouts: Arc<LayoutService>,
    licensing: Arc<Licensing>,
    hooks: AgentHooks,
    data_dir: PathBuf,
    started: Instant,
    /// The user's switch.
    wanted: AtomicBool,
    paused: AtomicBool,
    /// How often emergency recovery was used, whether agents could come in
    /// or not.
    emergencies: AtomicU64,
    /// Present while agents can come in. Locked while that changes.
    server: Mutex<Option<Server>>,
    state: Mutex<State>,
    /// Something in `state`, `paused` or a [`Cancel`] has changed.
    changed: Condvar,
    /// Held until the frontend has a status, so that an older one never goes
    /// out last.
    announcing: Mutex<()>,
}

impl std::fmt::Debug for AgentService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentService").finish_non_exhaustive()
    }
}

/// The agent behind a call.
#[derive(Clone)]
struct Caller<'a> {
    connection: u64,
    agent: i64,
    name: String,
    cancel: &'a Cancel,
}

/// A call that did not lead to anything, in words for the agent.
type Refused = String;

/// What a question and the activity list say about a change.
#[derive(Default)]
struct About {
    subject: Option<String>,
    new_name: Option<String>,
    app_name: Option<String>,
}

impl About {
    /// Of names only what the user can be shown.
    fn new(subject: Option<String>, app_name: Option<String>) -> Self {
        let shown = |name: Option<String>| {
            name.map(|name| plain_name(&name))
                .filter(|name| !name.trim().is_empty())
        };
        Self {
            subject: shown(subject),
            new_name: None,
            app_name: shown(app_name),
        }
    }
}

fn storage_error(error: StorageError) -> CommandError {
    let text = match error {
        StorageError::InvalidAgentName => {
            format!("An agent's name must have 1 to {MAX_AGENT_NAME_CHARS} characters.")
        }
        StorageError::AgentNameTaken => "Another agent already has this name.".to_owned(),
        StorageError::TooManyAgents => {
            format!("There can be no more than {MAX_AGENTS} agents. Remove one first.")
        }
        other => {
            tracing::error!(error = %other.log_safe(), "agents database error");
            return CommandError::new(ErrorCode::Storage, "Could not access the list of agents.");
        }
    };
    CommandError::new(ErrorCode::InvalidInput, text)
}

fn unix_time() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| i64::try_from(time.as_secs()).unwrap_or(0))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the server gets. It must not keep the service alive, which owns it.
struct Door(Weak<AgentService>);

impl Agents for Door {
    fn verifier(&self, agent: i64) -> Option<Verifier> {
        self.0.upgrade()?.stored_agent(agent).map(|a| a.verifier)
    }

    fn opened(&self, agent: i64, closer: CancellationToken) -> Option<u64> {
        self.0.upgrade()?.opened(agent, closer)
    }

    fn call(&self, connection: u64, tool: &str, arguments: Value, cancel: &Cancel) -> Reply {
        let Some(service) = self.0.upgrade() else {
            return Reply::failed(OFF);
        };
        match service.call(connection, tool, arguments, cancel) {
            Ok(value) => Reply::done(value),
            Err(text) => Reply::failed(text),
        }
    }

    fn cancelled(&self) {
        if let Some(service) = self.0.upgrade() {
            service.wake();
        }
    }

    fn closed(&self, connection: u64) {
        if let Some(service) = self.0.upgrade() {
            lock(&service.state).connections.remove(&connection);
            service.announce();
        }
    }
}

/// Keeps a question in sight for as long as it exists.
struct Shown<'a>(&'a AgentService);

impl<'a> Shown<'a> {
    fn new(service: &'a AgentService) -> Self {
        let shown = Self(service);
        // An overlay that comes back would come up on top of it.
        service.host.hold_sources(true);
        (service.hooks.attention)(true);
        shown
    }
}

impl Drop for Shown<'_> {
    fn drop(&mut self) {
        (self.0.hooks.attention)(false);
        self.0.host.hold_sources(false);
    }
}

// What the app itself uses.
impl AgentService {
    pub fn new(
        host: Arc<dyn OverlayService>,
        layouts: Arc<LayoutService>,
        licensing: Arc<Licensing>,
        data_dir: PathBuf,
        hooks: AgentHooks,
    ) -> Arc<Self> {
        Arc::new(Self {
            host,
            layouts,
            licensing,
            hooks,
            data_dir,
            started: Instant::now(),
            wanted: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            emergencies: AtomicU64::new(0),
            server: Mutex::new(None),
            state: Mutex::new(State {
                access: AgentAccess::Off,
                connections: HashMap::new(),
                next_connection: 1,
                limits: HashMap::new(),
                turn_taken: false,
                question: None,
                next_question: 1,
                activity: VecDeque::new(),
                next_activity: 1,
                made: HashMap::new(),
                placed: HashSet::new(),
            }),
            changed: Condvar::new(),
            announcing: Mutex::new(()),
        })
    }

    /// Takes the user's switch.
    pub fn set_wanted(self: &Arc<Self>, wanted: bool) {
        self.wanted.store(wanted, Ordering::SeqCst);
        self.refresh();
    }

    /// Lets agents in or closes the door, as the switch and the license say.
    /// Call it after either has changed.
    pub fn refresh(self: &Arc<Self>) {
        let mut server = lock(&self.server);
        let open = self.is_allowed();
        let settled = if open {
            server.is_some()
        } else {
            // Also after it could not be opened.
            server.is_none() && lock(&self.state).access == AgentAccess::Off
        };
        if settled {
            return;
        }
        let access = if open {
            let door = Arc::new(Door(Arc::downgrade(self)));
            match Server::start(self.data_dir.clone(), door) {
                Ok(started) => {
                    *server = Some(started);
                    AgentAccess::On
                }
                Err(error) => {
                    // The text can name a path with the user's name in it.
                    tracing::error!(kind = ?error.kind(), "could not let agents in");
                    AgentAccess::Failed
                }
            }
        } else {
            AgentAccess::Off
        };
        lock(&self.state).access = access;
        if access != AgentAccess::On {
            // A question that is still open notices that it is over.
            self.wake();
            *server = None;
            // The switch is the other way to say that they may go on.
            self.paused.store(false, Ordering::SeqCst);
        }
        drop(server);
        self.announce();
    }

    /// Closes the door because the app ends.
    pub fn close(&self) {
        self.wanted.store(false, Ordering::SeqCst);
        self.wake();
        *lock(&self.server) = None;
    }

    /// Whether agents may do anything at all, leaving a pause aside.
    fn is_allowed(&self) -> bool {
        self.wanted.load(Ordering::SeqCst) && self.licensing.require(Feature::AgentControl).is_ok()
    }

    /// Part of emergency recovery: from now on no agent changes anything.
    /// Waits for nothing that can take long, such as the database: the
    /// overlays are not hidden yet.
    pub fn pause(self: &Arc<Self>) {
        // Not while nobody can come in: there would be nothing to resume.
        let on = lock(&self.state).access == AgentAccess::On;
        if on {
            self.paused.store(true, Ordering::SeqCst);
        }
        // Even then: a change can still be under way. After the pause, so
        // that a change which starts from this count finds itself stopped.
        self.emergencies.fetch_add(1, Ordering::SeqCst);
        if !on {
            return;
        }
        self.wake();
        let service = Arc::clone(self);
        let announced = std::thread::Builder::new()
            .name("agents-paused".into())
            .spawn(move || service.announce());
        if announced.is_err() {
            tracing::error!("could not tell the window that the agents are paused");
        }
    }

    pub fn resume(&self) -> Result<AgentsStatus, CommandError> {
        self.paused.store(false, Ordering::SeqCst);
        self.announce();
        self.status()
    }

    pub fn status(&self) -> Result<AgentsStatus, CommandError> {
        let stored = self.stored(|storage| storage.agents().list())?;
        let state = lock(&self.state);
        let agents = stored
            .into_iter()
            .map(|agent| {
                let connections = || state.connections.values().filter(|c| c.agent == agent.id);
                AgentInfo {
                    id: agent.id,
                    name: agent.name,
                    created_at: agent.created_at,
                    last_seen_at: agent.last_seen_at,
                    connected: connections().next().is_some(),
                    may_read_titles: connections().any(|c| c.may_read_titles),
                }
            })
            .collect();
        Ok(AgentsStatus {
            access: state.access,
            paused: self.paused.load(Ordering::SeqCst),
            agents,
            question: state
                .question
                .as_ref()
                .filter(|question| question.answer.is_none())
                .map(|question| question.request.clone()),
            activity: state.activity.iter().rev().cloned().collect(),
        })
    }

    /// Gives a new agent its key.
    pub fn add(&self, name: &str) -> Result<AddedAgent, CommandError> {
        self.licensing.require(Feature::AgentControl)?;
        let failed = |text| CommandError::new(ErrorCode::Internal, text);
        let secret = Secret::new().map_err(|error| {
            tracing::error!(%error, "could not make a key for an agent");
            failed("The system did not provide random numbers for a key.")
        })?;
        let program = std::env::current_exe()
            .ok()
            .and_then(|path| dunce::simplified(&path).to_str().map(str::to_owned))
            .ok_or_else(|| failed("The app could not find out where it is installed."))?;
        let agent = self.stored(|storage| storage.agents().add(name, &secret.verifier()))?;
        self.announce();
        Ok(AddedAgent {
            status: self.status()?,
            id: agent.id,
            key: secret.key_for(agent.id),
            program,
        })
    }

    /// Takes an agent's key away and ends its connections.
    pub fn remove(&self, id: i64) -> Result<AgentsStatus, CommandError> {
        self.stored(|storage| storage.agents().remove(id))?;
        {
            let mut state = lock(&self.state);
            state.limits.remove(&id);
            state.connections.retain(|_, connection| {
                let stays = connection.agent != id;
                if !stays {
                    connection.closer.cancel();
                }
                stays
            });
        }
        self.wake();
        self.announce();
        self.status()
    }

    /// The user's answer to a question.
    pub fn answer(&self, id: u32, allow: bool) -> Result<(), CommandError> {
        let mut state = lock(&self.state);
        match &mut state.question {
            Some(question) if question.request.id == id && question.answer.is_none() => {
                question.answer = Some(allow);
                drop(state);
                self.wake();
                Ok(())
            }
            _ => Err(CommandError::new(
                ErrorCode::InvalidInput,
                "This question is no longer open.",
            )),
        }
    }

    fn stored<T>(
        &self,
        work: impl FnOnce(&Storage) -> Result<T, StorageError>,
    ) -> Result<T, CommandError> {
        let mut work = Some(work);
        let mut result = None;
        (self.hooks.storage)(&mut |storage| {
            if let Some(work) = work.take() {
                result = Some(work(storage));
            }
        });
        result
            .unwrap_or(Err(StorageError::Corrupt))
            .map_err(storage_error)
    }

    fn stored_agent(&self, id: i64) -> Option<StoredAgent> {
        self.stored(|storage| storage.agents().get(id)).ok()?
    }

    fn announce(&self) {
        let _announcing = lock(&self.announcing);
        if let Ok(status) = self.status() {
            (self.hooks.announce)(&status);
        }
    }

    /// Whoever waits looks again.
    fn wake(&self) {
        // Locked for a moment, so that nobody misses it between looking and
        // going to sleep.
        drop(lock(&self.state));
        self.changed.notify_all();
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }
}

// What the agents reach.
impl AgentService {
    fn opened(&self, agent: i64, closer: CancellationToken) -> Option<u64> {
        // Again, because it may have been removed during the handshake.
        let stored = self.stored_agent(agent)?;
        if let Err(error) = self.stored(|storage| storage.agents().seen(agent)) {
            tracing::warn!(code = ?error.code, "could not note that an agent was here");
        }
        let number = {
            let mut state = lock(&self.state);
            let number = state.next_connection;
            state.next_connection += 1;
            state.connections.insert(
                number,
                Connection {
                    agent,
                    name: stored.name,
                    closer,
                    may_read_titles: false,
                },
            );
            number
        };
        // Or a removal in between would have found no connection to end.
        if self.stored_agent(agent).is_none() {
            lock(&self.state).connections.remove(&number);
            return None;
        }
        tracing::info!(agent, "an agent has connected");
        self.announce();
        Some(number)
    }

    fn call(
        &self,
        connection: u64,
        tool: &str,
        arguments: Value,
        cancel: &Cancel,
    ) -> Result<Value, Refused> {
        let caller = {
            let mut state = lock(&self.state);
            let known = state.connections.get(&connection).ok_or(OFF)?;
            let (agent, name) = (known.agent, known.name.clone());
            let now = self.now();
            state
                .limits
                .entry(agent)
                .or_insert_with(|| AgentLimits::new(now))
                .call(now)
                .map_err(|reason| reason.to_string())?;
            Caller {
                connection,
                agent,
                name,
                cancel,
            }
        };
        self.check(&caller)?;
        self.perform(&caller, tools::parse(tool, arguments)?)
    }

    /// Whether the agent may still do anything.
    fn check(&self, caller: &Caller<'_>) -> Result<(), Refused> {
        if !self.is_allowed()
            || !lock(&self.state)
                .connections
                .contains_key(&caller.connection)
        {
            return Err(OFF.into());
        }
        if self.paused.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        if caller.cancel.is_cancelled() {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    fn perform(&self, caller: &Caller<'_>, call: ToolCall) -> Result<Value, Refused> {
        let text = |error: CommandError| error.message;
        match call {
            ToolCall::GetStatus => self.describe_app(),
            ToolCall::ListSources { include_titles } => {
                self.may_read_titles(caller, include_titles)?;
                let sources = self.host.sources().map_err(text)?;
                Ok(describe_sources(&sources, include_titles))
            }
            ToolCall::ListOverlays { include_titles } => {
                self.may_read_titles(caller, include_titles)?;
                let overlays = self.user_overlays();
                let overlays: Vec<Value> = overlays
                    .iter()
                    .map(|info| self.describe(info, include_titles))
                    .collect();
                Ok(json!({ "overlays": overlays }))
            }
            ToolCall::CreateOverlay(request) => self.change(
                caller,
                || {
                    let mut request = request.clone();
                    // Where it goes is part of what is judged.
                    let frame = self.host.frame_for_new(&request).map_err(text)?;
                    request.frame = Some(frame);
                    Ok(AgentAction::Create(request))
                },
                || About::new(request.name.clone(), self.app_name(request.target)),
                |action| {
                    let AgentAction::Create(request) = action else {
                        return Err(CHANGED.into());
                    };
                    let info = self.host.create(request).map_err(text)?;
                    let mut state = lock(&self.state);
                    state.made.insert(info.id, request.name.clone());
                    drop(state);
                    Ok(json!({ "overlay": self.describe(&info, false) }))
                },
            ),
            ToolCall::UpdateOverlay { overlay, change } => {
                let patch = || -> Result<OverlayPatch, Refused> {
                    let info = self.overlay(overlay)?;
                    Ok(change.patch(&info.config))
                };
                self.change(
                    caller,
                    || patch().map(|patch| AgentAction::Update { overlay, patch }),
                    || {
                        let patch = patch().unwrap_or_default();
                        let mut about = self.about_overlay(overlay, patch.target);
                        let new = About::new(patch.name, None).subject;
                        about.new_name = new.filter(|new| about.subject.as_ref() != Some(new));
                        about
                    },
                    |action| {
                        let AgentAction::Update { patch, .. } = action else {
                            return Err(CHANGED.into());
                        };
                        let info = self.host.update(overlay, patch).map_err(text)?;
                        let mut state = lock(&self.state);
                        if let (Some(name), Some(known)) =
                            (&patch.name, state.made.get_mut(&overlay))
                        {
                            *known = Some(name.clone());
                        }
                        // It may be more in the way now, and counts from here on.
                        if patch.frame.is_some()
                            || patch.visible == Some(true)
                            || patch.opacity_percent.is_some()
                            || patch.always_on_top == Some(true)
                            || patch.click_through == Some(false)
                        {
                            state.placed.insert(overlay);
                        }
                        drop(state);
                        Ok(json!({ "overlay": self.describe(&info, false) }))
                    },
                )
            }
            ToolCall::CloseOverlay { overlay } => self.change(
                caller,
                || Ok(AgentAction::Close { overlay }),
                || self.about_overlay(overlay, None),
                |_| {
                    self.host.close(overlay).map_err(text)?;
                    lock(&self.state).made.remove(&overlay);
                    Ok(json!({ "closed": true }))
                },
            ),
            ToolCall::HideAllOverlays => self.change(
                caller,
                || Ok(AgentAction::HideAll),
                About::default,
                |_| {
                    let shown = self.user_overlays();
                    let shown = shown.iter().filter(|info| info.config.visible);
                    let ids: Vec<OverlayId> = shown.map(|info| info.id).collect();
                    self.host.set_visible(&ids, false);
                    (self.hooks.hidden)(&ids);
                    Ok(json!({ "hidden": ids.len() }))
                },
            ),
            ToolCall::SetPrivacyMode { on } => self.change(
                caller,
                || Ok(AgentAction::PrivacyMode { on }),
                About::default,
                |_| {
                    let on = self.host.set_privacy_mode(on).map_err(text)?;
                    Ok(json!({ "privacy_mode": on }))
                },
            ),
            ToolCall::BringOverlaysOnScreen => self.change(
                caller,
                || Ok(AgentAction::BringOnScreen),
                About::default,
                |_| {
                    let before = self.user_overlays();
                    let moved = self.host.bring_on_screen().map_err(text)?;
                    let was = |now: &OverlayInfo| {
                        let before = before.iter().find(|info| info.id == now.id);
                        before.map(|info| info.config.frame)
                    };
                    let elsewhere = self.user_overlays().into_iter();
                    let elsewhere = elsewhere.filter(|now| was(now) != Some(now.config.frame));
                    let mut state = lock(&self.state);
                    state.placed.extend(elsewhere.map(|info| info.id));
                    drop(state);
                    Ok(json!({ "moved_any": moved }))
                },
            ),
            ToolCall::ListLayouts => {
                let layouts: Vec<Value> = self
                    .layouts
                    .list()
                    .map_err(text)?
                    .iter()
                    .map(|layout| {
                        json!({
                            "id": layout.id,
                            "name": layout.name,
                            "overlay_count": layout.overlay_count,
                        })
                    })
                    .collect();
                Ok(json!({ "layouts": layouts }))
            }
            ToolCall::OpenLayout { layout, keep_open } => self.change(
                caller,
                || {
                    let (_, overlays) = self.layouts.contents(layout).map_err(text)?;
                    Ok(AgentAction::OpenLayout {
                        overlays,
                        keep_open,
                    })
                },
                || self.about_layout(layout),
                |_| {
                    let (result, opened) = self
                        .layouts
                        .open(layout, keep_open, By::Agent)
                        .map_err(text)?;
                    let mut state = lock(&self.state);
                    // Their names are the user's, not the agent's.
                    state.made.extend(opened.iter().map(|id| (*id, None)));
                    drop(state);
                    Ok(json!({
                        "opened_overlay_ids": opened,
                        "waiting_for_their_source": result.waiting,
                        "failed": result.failed,
                    }))
                },
            ),
            ToolCall::SaveLayout { name, overlays } => self.change(
                caller,
                || {
                    Ok(AgentAction::SaveLayout {
                        name: name.clone(),
                        overlays: overlays.clone(),
                    })
                },
                || About::new(Some(name.clone()), None),
                |_| {
                    let layout = self
                        .layouts
                        .save(&name, &overlays, By::Agent)
                        .map_err(text)?;
                    Ok(json!({ "layout_id": layout.id }))
                },
            ),
            ToolCall::ReplaceLayout { layout, overlays } => self.change(
                caller,
                || {
                    let overlays = overlays.clone();
                    self.existing_layout(layout, AgentAction::ReplaceLayout { overlays })
                },
                || self.about_layout(layout),
                |_| {
                    let layout = self
                        .layouts
                        .update(layout, &overlays, By::Agent)
                        .map_err(text)?;
                    Ok(json!({ "layout_id": layout.id }))
                },
            ),
            ToolCall::DeleteLayout { layout } => self.change(
                caller,
                || self.existing_layout(layout, AgentAction::DeleteLayout),
                || self.about_layout(layout),
                |_| {
                    self.layouts.delete(layout).map_err(text)?;
                    Ok(json!({ "deleted": true }))
                },
            ),
        }
    }

    /// The user is not asked about a layout that is not there.
    fn existing_layout(&self, id: i64, action: AgentAction) -> Result<AgentAction, Refused> {
        let found = self.layouts.contents(id);
        found.map(|_| action).map_err(|error| error.message)
    }

    fn may_read_titles(&self, caller: &Caller<'_>, wanted: bool) -> Result<(), Refused> {
        if !wanted {
            return Ok(());
        }
        let connection = caller.connection;
        let granted = |state: &State| {
            let connection = state.connections.get(&connection);
            connection.is_some_and(|connection| connection.may_read_titles)
        };
        if granted(&lock(&self.state)) {
            return Ok(());
        }
        self.change(
            caller,
            || Ok(AgentAction::ReadTitles),
            About::default,
            |_| {
                if let Some(connection) = lock(&self.state).connections.get_mut(&connection) {
                    connection.may_read_titles = true;
                }
                Ok(Value::Null)
            },
        )
        .map(|_| ())
        .map_err(|refused| {
            format!("{refused} Without include_titles you get the names of apps, which needs no permission.")
        })
    }

    /// Does one thing that is more than looking. `action` says what it is as
    /// things are now, `about` what the user knows it by, and `act` does it.
    fn change(
        &self,
        caller: &Caller<'_>,
        action: impl Fn() -> Result<AgentAction, Refused>,
        about: impl Fn() -> About,
        act: impl FnOnce(&AgentAction) -> Result<Value, Refused>,
    ) -> Result<Value, Refused> {
        let _turn = self.take_turn(caller)?;
        let mut wanted = action()?;
        let deed = AgentDeed::from(&wanted);
        let about = about();
        let note = |outcome| self.note(caller, deed, &about, outcome);
        let blocked = |reason: BlockReason| {
            note(AgentOutcome::Blocked);
            reason.to_string()
        };
        let mut outcome = AgentOutcome::Done;
        match self.judge(caller, &wanted) {
            Verdict::Allow => {}
            Verdict::Block(reason) => return Err(blocked(reason)),
            Verdict::Ask(reasons) => {
                self.may_ask(caller).map_err(blocked)?;
                if let Err(text) = self.ask(caller, deed, &about, &reasons) {
                    note(AgentOutcome::Refused);
                    return Err(text);
                }
                wanted = action()?;
                let agreed = match self.judge(caller, &wanted) {
                    Verdict::Allow => true,
                    Verdict::Ask(now) => now.iter().all(|reason| reasons.contains(reason)),
                    Verdict::Block(_) => false,
                };
                if !agreed {
                    note(AgentOutcome::Failed);
                    return Err(CHANGED.into());
                }
                outcome = AgentOutcome::Allowed;
            }
        }
        let emergencies = self.emergencies.load(Ordering::SeqCst);
        // The last moment to stop it.
        self.check(caller)?;
        let result = catch_unwind(AssertUnwindSafe(|| act(&wanted)))
            .unwrap_or_else(|_| Err("Something went wrong in the app.".into()));
        let stopped = self.paused.load(Ordering::SeqCst);
        if stopped || self.emergencies.load(Ordering::SeqCst) != emergencies {
            // The user has pressed the emergency shortcut meanwhile. It may
            // have come before this change.
            let were_visible = self.host.emergency();
            (self.hooks.hidden)(&were_visible);
        }
        note(if result.is_ok() {
            outcome
        } else {
            AgentOutcome::Failed
        });
        result
    }

    /// Waits until no other agent changes anything. Not while one of them
    /// waits for the user, which can take longer than an agent has patience.
    fn take_turn(&self, caller: &Caller<'_>) -> Result<Turn<'_>, Refused> {
        let mut state = lock(&self.state);
        while state.turn_taken {
            if state.question.is_some() {
                return Err(ASKING.into());
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.turn_taken = true;
        drop(state);
        let turn = Turn(self);
        self.check(caller)?;
        Ok(turn)
    }

    fn judge(&self, caller: &Caller<'_>, action: &AgentAction) -> Verdict {
        let overlays = self.host.overlays();
        let layouts = match action {
            // One that cannot be read says so when it is saved.
            AgentAction::SaveLayout { .. } => self.layouts.list().map_or(0, |list| list.len()),
            _ => 0,
        };
        let desktop = match action {
            AgentAction::Create(_)
            | AgentAction::Update { .. }
            | AgentAction::OpenLayout { .. }
            | AgentAction::BringOnScreen => self.host.desktop().unwrap_or_default(),
            _ => DesktopLayout::default(),
        };
        let sources = match action {
            AgentAction::Create(_) | AgentAction::Update { .. } | AgentAction::BringOnScreen
                if Situation::needs_sources(&overlays) =>
            {
                self.host.sources().unwrap_or_default()
            }
            _ => SourceList::default(),
        };
        let privacy_mode = self.host.privacy_mode();
        let mut state = lock(&self.state);
        // Ids are never used again, so nothing but memory is lost with them.
        let is_open = |id: &OverlayId| overlays.iter().any(|info| info.id == *id);
        state.made.retain(|id, _| is_open(id));
        state.placed.retain(is_open);
        let made_by_agents: HashSet<OverlayId> = state.made.keys().copied().collect();
        let placed_by_agents = made_by_agents.union(&state.placed).copied().collect();
        let connection = state.connections.get(&caller.connection);
        let may_read_titles = connection.is_some_and(|c| c.may_read_titles);
        drop(state);
        judge(
            action,
            &Situation {
                overlays: &overlays,
                made_by_agents: &made_by_agents,
                placed_by_agents: &placed_by_agents,
                desktop: &desktop,
                sources: &sources,
                privacy_mode,
                layouts,
                may_read_titles,
            },
        )
    }

    fn may_ask(&self, caller: &Caller<'_>) -> Result<(), BlockReason> {
        let state = lock(&self.state);
        let limits = state.limits.get(&caller.agent);
        limits.map_or(Ok(()), |limits| limits.may_ask(self.now()))
    }

    /// Asks the user and waits for the answer. The caller has the turn.
    fn ask(
        &self,
        caller: &Caller<'_>,
        deed: AgentDeed,
        about: &About,
        reasons: &[ConsentReason],
    ) -> Result<(), Refused> {
        let timeout = self.hooks.consent_timeout;
        {
            let mut state = lock(&self.state);
            let id = state.next_question;
            state.next_question += 1;
            state.question = Some(Question {
                request: ConsentRequest {
                    id,
                    agent: caller.name.clone(),
                    deed,
                    subject: about.subject.clone(),
                    new_name: about.new_name.clone(),
                    app_name: about.app_name.clone(),
                    reasons: reasons.to_vec(),
                    timeout_seconds: u32::try_from(timeout.as_secs()).unwrap_or(u32::MAX),
                },
                answer: None,
            });
        }
        // Agents that wait for their turn are told that it will take a while.
        self.wake();
        self.announce();
        let shown = Shown::new(self);

        let until = Instant::now() + timeout;
        let result = loop {
            if let Err(over) = self.check(caller) {
                break Err(over);
            }
            let state = lock(&self.state);
            let answer = state.question.as_ref().and_then(|question| question.answer);
            match answer {
                Some(true) => break Ok(()),
                Some(false) => break Err(SAID_NO.to_owned()),
                None => {}
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(NO_ANSWER.to_owned());
            }
            // Short enough that nothing depends on being woken in time: what
            // `check` looks at is not under this lock.
            let wait = left.min(Duration::from_millis(500));
            drop(
                self.changed
                    .wait_timeout(state, wait)
                    .unwrap_or_else(PoisonError::into_inner),
            );
        };
        {
            let mut state = lock(&self.state);
            state.question = None;
            let now = self.now();
            // An agent that takes its question back has bothered the user, too.
            if let Some(limits) = state.limits.get_mut(&caller.agent) {
                limits.answered(result.is_ok(), now);
            }
        }
        drop(shown);
        self.announce();
        result
    }

    /// Writes down what an agent did. The log gets no names.
    fn note(&self, caller: &Caller<'_>, deed: AgentDeed, about: &About, outcome: AgentOutcome) {
        tracing::info!(
            agent = caller.agent,
            ?deed,
            ?outcome,
            "an agent did something"
        );
        {
            let mut state = lock(&self.state);
            let id = state.next_activity;
            state.next_activity += 1;
            if state.activity.len() >= ACTIVITY_KEPT {
                state.activity.pop_front();
            }
            state.activity.push_back(AgentActivity {
                id,
                at: unix_time(),
                agent: caller.name.clone(),
                deed,
                subject: about.subject.clone().or_else(|| about.app_name.clone()),
                outcome,
            });
        }
        self.announce();
    }

    /// The overlays without the capture screen's preview.
    fn user_overlays(&self) -> Vec<OverlayInfo> {
        let mut overlays = self.host.overlays();
        overlays.retain(|info| !info.preview);
        overlays
    }

    fn overlay(&self, id: OverlayId) -> Result<OverlayInfo, Refused> {
        self.user_overlays()
            .into_iter()
            .find(|info| info.id == id)
            .ok_or_else(|| BlockReason::OverlayNotFound.to_string())
    }

    /// The name of the app or monitor behind a source, for the user.
    fn app_name(&self, target: CaptureTarget) -> Option<String> {
        let sources = self.host.sources().ok()?;
        let name = match target {
            CaptureTarget::Window { id } => {
                let window = sources.windows.iter().find(|window| window.id == id)?;
                window.app_name.reveal().to_owned()
            }
            CaptureTarget::Monitor { id } => {
                let monitor = sources.monitors.iter().find(|monitor| monitor.id == id)?;
                monitor.name.clone()
            }
        };
        (!name.is_empty()).then_some(name)
    }

    /// `target` is what it will show, if that changes.
    fn about_overlay(&self, id: OverlayId, target: Option<CaptureTarget>) -> About {
        let Ok(info) = self.overlay(id) else {
            return About::default();
        };
        let app_name = match target {
            Some(target) => self.app_name(target),
            None => Some(info.config.source.app_name.reveal().to_owned()),
        };
        About::new(Some(info.config.name), app_name)
    }

    fn about_layout(&self, id: i64) -> About {
        About::new(self.layouts.contents(id).ok().map(|(name, _)| name), None)
    }

    fn describe_app(&self) -> Result<Value, Refused> {
        let permission = self.host.status().permission;
        let monitors = match permission {
            PermissionState::Granted => self.host.sources().ok(),
            _ => None,
        };
        let monitors = monitors.unwrap_or_default().monitors;
        Ok(json!({
            "may_capture_the_screen": permission == PermissionState::Granted,
            "privacy_mode": self.host.privacy_mode(),
            "overlay_count": self.user_overlays().len(),
            "layout_count": self.layouts.list().map_or(0, |list| list.len()),
            "monitors": monitors.iter().map(describe_monitor).collect::<Vec<_>>(),
        }))
    }

    /// An overlay as agents see it. Its name is often the title of the window
    /// it shows, so without `titles` it is only there if an agent chose it.
    fn describe(&self, info: &OverlayInfo, titles: bool) -> Value {
        let config = &info.config;
        let made = lock(&self.state).made.get(&info.id).cloned();
        let own_name = made.iter().flatten().any(|name| name.trim() == config.name);
        let mut described = json!({
            "id": info.id,
            "opened_by": if made.is_some() { "agent" } else { "user" },
            "state": info.state,
            "private": config.sensitive,
            "visible": config.visible,
            "hidden_by_privacy_mode": info.hidden_by_privacy_mode,
            "frozen": info.frozen,
            "frame": config.frame,
            "opacity_percent": config.opacity_percent,
            "click_through": config.click_through,
            "interactive": info.interactive,
            "always_on_top": config.always_on_top,
            "refresh_rate": match config.refresh_rate {
                RefreshRate::Fps15 => "15",
                RefreshRate::Fps30 => "30",
                RefreshRate::Fps60 => "60",
            },
            "show_mouse_pointer": config.show_cursor,
            "keep_out_of_recordings": config.exclude_from_capture || config.sensitive,
            "corner_radius": config.style.corner_radius,
            "border_width": config.style.border_width,
            "shadow": config.style.shadow,
            "fit": config.view.fit,
            "zoom_percent": config.view.zoom_percent,
            "pan_x": config.view.pan_x,
            "pan_y": config.view.pan_y,
        });
        if own_name || (titles && !config.sensitive) {
            described["name"] = shortened(&config.name).into();
        }
        if !config.sensitive {
            let source = &config.source;
            let mut shows = match source.target {
                CaptureTarget::Window { id } => json!({
                    "kind": "window", "id": id, "app": shortened(source.app_name.reveal()),
                }),
                CaptureTarget::Monitor { id } => json!({
                    "kind": "monitor", "id": id, "name": shortened(source.label.reveal()),
                }),
            };
            if titles && !source.target.is_monitor() {
                shows["title"] = shortened(source.label.reveal()).into();
            }
            described["source"] = shows;
            described["source_size"] = json!(info.source_size);
            described["crop"] = json!(config.crop);
        }
        described
    }
}

/// The right to change something. The next agent gets it when this is gone.
struct Turn<'a>(&'a AgentService);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).turn_taken = false;
        self.0.changed.notify_all();
    }
}

fn shortened(text: &str) -> String {
    text.chars().take(MAX_TEXT_CHARS).collect()
}

fn describe_monitor(monitor: &ulo_core::engine::MonitorInfo) -> Value {
    json!({
        "id": monitor.id,
        "name": shortened(&monitor.name),
        "bounds": monitor.bounds,
        "scale_percent": monitor.scale_percent,
        "primary": monitor.primary,
    })
}

fn describe_sources(sources: &SourceList, titles: bool) -> Value {
    let windows: Vec<Value> = sources
        .windows
        .iter()
        .map(|window| {
            let mut described = json!({
                "id": window.id,
                "app": shortened(window.app_name.reveal()),
                "bounds": window.bounds,
                "minimized": window.minimized,
            });
            if titles {
                described["title"] = shortened(window.title.reveal()).into();
            }
            described
        })
        .collect();
    let monitors: Vec<Value> = sources.monitors.iter().map(describe_monitor).collect();
    json!({ "windows": windows, "monitors": monitors })
}
