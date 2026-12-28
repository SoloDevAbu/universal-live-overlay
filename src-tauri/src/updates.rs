//! Looks for a new version of the app, downloads it when the user says so and
//! puts it in place. This is the only part of the app that goes online.
//!
//! What it promises:
//!
//! - With "Check for updates" switched off nothing goes online, also not on
//!   request, and what is under way is broken off.
//! - The app looks by itself once a day, and never before the user has been
//!   told so on the first page of the introduction. Who skips the rest has
//!   some time to reach the switch. A look that fails is not reported unless
//!   the user asked for it: being offline is normal.
//! - Nothing is downloaded or installed without the user asking for it.
//! - Before the app is replaced every overlay is closed the way "Quit" does.
//!
//! The network and the installer are behind [`UpdateSource`], so all of this
//! is tested without either.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ulo_core::ipc::{CommandError, ErrorCode};
use ulo_core::update::{UpdateDetails, UpdateProblem, UpdateStage, UpdateStatus, next_check_in};
use ulo_storage::Fact;

use crate::shortcuts::WithStorage;

/// The app does not look for updates in its first moments, when it has
/// overlays to open, nor right after the introduction.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);

/// The longest wait before asking the clock again whether a look is due. A
/// wait stands still while the computer sleeps, the clock does not.
const LONGEST_NAP: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(15 * 60)
};

/// Breaks off work that is under way on another thread.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    abort: Option<Box<dyn FnOnce() + Send>>,
}

impl CancelToken {
    fn state(&self) -> MutexGuard<'_, CancelState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_cancelled(&self) -> bool {
        self.state().cancelled
    }

    /// `abort` runs when the token is cancelled, or now if it already is.
    pub fn on_cancel(&self, abort: impl FnOnce() + Send + 'static) {
        let mut state = self.state();
        if state.cancelled {
            drop(state);
            abort();
        } else {
            state.abort = Some(Box::new(abort));
        }
    }

    /// From now on the token counts as cancelled. Returns what breaks off the
    /// work, for a caller that holds a lock and wants to let go of it first.
    fn mark(&self) -> Option<Box<dyn FnOnce() + Send>> {
        let mut state = self.state();
        state.cancelled = true;
        state.abort.take()
    }

    #[cfg(test)]
    pub fn cancel(&self) {
        if let Some(abort) = self.mark() {
            abort();
        }
    }
}

/// Told how much of a download has arrived, in percent.
pub type Progress = Box<dyn Fn(u8) + Send + Sync>;

/// The update server and the installer. All calls come from one worker
/// thread and may take as long as they need, but have to end soon after
/// their token is cancelled.
pub trait UpdateSource: Send + Sync {
    /// Whether this build knows where to look and what to trust.
    fn supported(&self) -> bool;
    /// Asks for a version newer than this one.
    fn check(&self, cancel: &CancelToken) -> Result<Option<UpdateDetails>, UpdateProblem>;
    /// Downloads the version found last and makes sure that it is genuine.
    fn download(&self, cancel: &CancelToken, progress: Progress) -> Result<(), UpdateProblem>;
    /// Puts the downloaded version in place. `close` ends what the app is
    /// doing and is called when nothing can stop the installation any more
    /// but the system itself. On Windows this only returns when it failed,
    /// because the installer ends the app.
    fn install(&self, close: Box<dyn Fn() + Send + Sync>) -> Result<(), UpdateProblem>;
}

/// What the service needs from the rest of the app.
pub struct UpdateHooks {
    pub storage: WithStorage,
    /// Tells the frontend.
    pub announce: Box<dyn Fn(&UpdateStatus) + Send + Sync>,
    /// Closes every overlay and ends every capture.
    pub close: Arc<dyn Fn() + Send + Sync>,
    /// Closes the overlays and starts the app anew.
    pub restart: Box<dyn Fn() + Send + Sync>,
}

enum Wake {
    Check,
    Download,
    Install,
    /// Something that decides when to look has changed.
    Look,
}

#[derive(Default)]
struct State {
    status: UpdateStatus,
    /// The user's switch.
    allowed: bool,
    /// Whether the app may look without being asked.
    by_itself: bool,
    /// No look by itself before this.
    earliest: Option<Instant>,
    failed_at: Option<i64>,
    /// The work that is under way, if it can be broken off.
    running: Option<CancelToken>,
}

impl State {
    /// The app is not where it was installed any more. For the rest of this
    /// run that is all there is to say: no update could be put in place, and
    /// looking for one would only hide the warning.
    fn is_displaced(&self) -> bool {
        self.status.problem == Some(UpdateProblem::AppDisplaced)
    }
}

pub struct UpdateService {
    source: Arc<dyn UpdateSource>,
    hooks: UpdateHooks,
    state: Mutex<State>,
    wake: Mutex<Sender<Wake>>,
    first_check_delay: Duration,
}

impl std::fmt::Debug for UpdateService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateService").finish_non_exhaustive()
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

impl UpdateService {
    /// `allowed` is the user's switch, `by_itself` whether the app may look
    /// without being asked. The worker thread sleeps until there is work or
    /// a look is due, and is not started in a build without updates.
    pub fn start(
        source: Arc<dyn UpdateSource>,
        hooks: UpdateHooks,
        allowed: bool,
        by_itself: bool,
        first_check_delay: Duration,
    ) -> std::io::Result<Arc<Self>> {
        let mut state = State {
            allowed,
            by_itself,
            earliest: Some(Instant::now() + first_check_delay),
            ..State::default()
        };
        state.status.supported = source.supported();
        (hooks.storage)(&mut |storage| {
            let facts = storage.facts();
            state.status.checked_at = facts
                .get(Fact::UpdatesCheckedAt)
                .ok()
                .flatten()
                .and_then(|text| text.parse().ok());
            match facts.take(Fact::UpdatingFrom) {
                Ok(Some(version)) if version == env!("CARGO_PKG_VERSION") => {
                    // Still the old version: the installer did not finish.
                    state.status.problem = Some(UpdateProblem::InstallFailed);
                    tracing::warn!("the last update was not installed");
                }
                Ok(Some(version)) => state.status.updated_from = Some(version),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(error = %error.log_safe(), "could not read whether the app was updated");
                }
            }
        });

        let supported = state.status.supported;
        let (sender, receiver) = mpsc::channel();
        let service = Arc::new(Self {
            source,
            hooks,
            state: Mutex::new(state),
            wake: Mutex::new(sender),
            first_check_delay,
        });
        if supported {
            let weak = Arc::downgrade(&service);
            std::thread::Builder::new()
                .name("ulo-updates".into())
                .spawn(move || Self::work(&receiver, &weak))?;
        }
        Ok(service)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self, wake: Wake) {
        // The thread is only gone when the app ends.
        let _ = self
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(wake);
    }

    pub fn status(&self) -> UpdateStatus {
        self.state().status.clone()
    }

    /// Whether this start belongs to an update the user asked for. The main
    /// window then shows, whatever way the app was started.
    pub fn follows_an_update(&self) -> bool {
        let status = &self.state().status;
        status.updated_from.is_some() || status.problem == Some(UpdateProblem::InstallFailed)
    }

    /// Changes the state and tells the frontend if that changed the status.
    /// Announced under the lock, so the frontend hears of changes in order.
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state();
        let before = state.status.clone();
        let result = change(&mut state);
        if state.status != before {
            (self.hooks.announce)(&state.status);
        }
        result
    }

    /// Takes the user's switch. Switched off, it breaks off what is under
    /// way. An update that is already downloaded can still be installed,
    /// because that needs no network.
    pub fn set_allowed(&self, allowed: bool) {
        let abort = self.change(|state| {
            if state.allowed == allowed {
                return None;
            }
            state.allowed = allowed;
            if allowed
                || state.is_displaced()
                || matches!(
                    state.status.stage,
                    UpdateStage::Ready | UpdateStage::Installing
                )
            {
                return None;
            }
            state.status.stage = UpdateStage::Idle;
            if state.status.update.take().is_some() {
                // Without it, "nothing newer" would be a wrong answer to keep.
                state.status.checked_at = None;
            }
            state.status.progress_percent = None;
            state.status.problem = None;
            // Marked under the lock, so work that ends at this moment sees it
            // and leaves the status alone.
            state.running.take()?.mark()
        });
        if let Some(abort) = abort {
            abort();
        }
        self.wake(Wake::Look);
    }

    /// From now on the app may look for updates by itself.
    pub fn may_look_by_itself(&self) {
        {
            let mut state = self.state();
            state.by_itself = true;
            state.earliest = Some(Instant::now() + self.first_check_delay);
        }
        self.wake(Wake::Look);
    }

    /// Moves from one of the stages `from` to `to` and starts the work of it.
    /// Pressed twice, it does the work once.
    fn begin(
        &self,
        from: &[UpdateStage],
        to: UpdateStage,
        needs_network: bool,
        wake: Wake,
    ) -> Result<UpdateStatus, CommandError> {
        let (started, status) = self.change(|state| {
            if !state.status.supported {
                return Err(CommandError::new(
                    ErrorCode::Unsupported,
                    "This build of the app does not look for updates.",
                ));
            }
            if needs_network && !state.allowed {
                return Err(CommandError::new(
                    ErrorCode::UpdatesOff,
                    "Checking for updates is switched off in the settings.",
                ));
            }
            let started = from.contains(&state.status.stage) && !state.is_displaced();
            if started {
                state.status.stage = to;
                state.status.problem = None;
                state.status.progress_percent = None;
            }
            Ok((started, state.status.clone()))
        })?;
        if started {
            self.wake(wake);
        }
        Ok(status)
    }

    /// Looks for a new version because the user asked for it.
    pub fn check(&self) -> Result<UpdateStatus, CommandError> {
        self.begin(
            &[UpdateStage::Idle, UpdateStage::Available],
            UpdateStage::Checking,
            true,
            Wake::Check,
        )
    }

    pub fn download(&self) -> Result<UpdateStatus, CommandError> {
        self.begin(
            &[UpdateStage::Available],
            UpdateStage::Downloading,
            true,
            Wake::Download,
        )
    }

    /// Puts the downloaded version in place, which ends the app.
    pub fn install(&self) -> Result<UpdateStatus, CommandError> {
        self.begin(
            &[UpdateStage::Ready],
            UpdateStage::Installing,
            false,
            Wake::Install,
        )
    }

    fn work(receiver: &Receiver<Wake>, service: &Weak<Self>) {
        loop {
            let wait = match service.upgrade() {
                Some(service) => service.until_next_look(),
                None => return,
            };
            let wake = match wait {
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(wait) => receiver.recv_timeout(wait.min(LONGEST_NAP)),
            };
            let Some(service) = service.upgrade() else {
                return;
            };
            if matches!(wake, Err(RecvTimeoutError::Disconnected)) {
                return;
            }
            let handled = catch_unwind(AssertUnwindSafe(|| match wake {
                // A look can be due when a request arrives; the request comes first.
                Ok(Wake::Check) => service.look(true),
                Ok(Wake::Download) => service.fetch(),
                Ok(Wake::Install) => service.put_in_place(),
                Ok(Wake::Look) => {}
                Err(_) => {
                    if service.until_next_look() == Some(Duration::ZERO) {
                        service.look(false);
                    }
                }
            }));
            if handled.is_err() {
                tracing::error!("a step of an update failed unexpectedly");
                service.give_up_step();
            }
        }
    }

    /// Ends a step that went wrong in a way nobody expected, as if it had
    /// failed, so that the user can try again.
    fn give_up_step(&self) {
        self.change(|state| {
            state.running = None;
            state.failed_at = Some(unix_now());
            state.status.progress_percent = None;
            let known = if state.status.update.is_some() {
                UpdateStage::Available
            } else {
                UpdateStage::Idle
            };
            let (stage, problem) = match state.status.stage {
                UpdateStage::Checking => (known, UpdateProblem::BadAnswer),
                UpdateStage::Downloading => (UpdateStage::Available, UpdateProblem::BadAnswer),
                UpdateStage::Installing => (UpdateStage::Ready, UpdateProblem::InstallFailed),
                UpdateStage::Idle | UpdateStage::Available | UpdateStage::Ready => return,
            };
            state.status.stage = stage;
            state.status.problem = Some(problem);
        });
    }

    /// How long until the app looks by itself. `None` when it does not.
    fn until_next_look(&self) -> Option<Duration> {
        let state = self.state();
        let waits = matches!(
            state.status.stage,
            UpdateStage::Idle | UpdateStage::Available
        );
        if !(state.allowed && state.by_itself && waits) || state.is_displaced() {
            return None;
        }
        let seconds = next_check_in(unix_now(), state.status.checked_at, state.failed_at);
        let due = Duration::from_secs(u64::try_from(seconds).unwrap_or(0));
        let held_back = state.earliest.map_or(Duration::ZERO, |earliest| {
            earliest.saturating_duration_since(Instant::now())
        });
        Some(due.max(held_back))
    }

    /// Allows work to go online, unless the user has switched that off since
    /// it was asked for, or it was done already.
    fn go_online(&self, stage: Option<UpdateStage>) -> Option<CancelToken> {
        let mut state = self.state();
        if !state.allowed || stage.is_some_and(|stage| state.status.stage != stage) {
            return None;
        }
        let token = CancelToken::default();
        state.running = Some(token.clone());
        Some(token)
    }

    fn look(&self, asked: bool) {
        let Some(token) = self.go_online(asked.then_some(UpdateStage::Checking)) else {
            return;
        };
        let answer = self.source.check(&token);
        let now = unix_now();
        let nothing_newer = match &answer {
            Ok(update) => Some(update.is_none()),
            Err(_) => None,
        };
        let in_time = self.change(|state| {
            if token.is_cancelled() {
                return false;
            }
            state.running = None;
            // The user can have asked while the app was looking by itself.
            // Then this is the answer to that, too.
            let asked = state.status.stage == UpdateStage::Checking;
            match answer {
                Ok(update) => {
                    state.failed_at = None;
                    state.status.checked_at = Some(now);
                    state.status.problem = None;
                    state.status.stage = match (&update, state.status.stage) {
                        // The user has meanwhile asked for the version known
                        // from before; that request is next.
                        (Some(_), UpdateStage::Downloading) => UpdateStage::Downloading,
                        (Some(_), _) => UpdateStage::Available,
                        (None, _) => UpdateStage::Idle,
                    };
                    state.status.update = update;
                }
                Err(problem) => {
                    tracing::info!(?problem, asked, "could not look for updates");
                    state.failed_at = Some(now);
                    if asked {
                        state.status.problem = Some(problem);
                        // What was known before is still true.
                        state.status.stage = if state.status.update.is_some() {
                            UpdateStage::Available
                        } else {
                            UpdateStage::Idle
                        };
                    }
                }
            }
            true
        });
        match nothing_newer.filter(|_| in_time) {
            Some(true) => self.remember(Fact::UpdatesCheckedAt, &now.to_string()),
            // The version that was found is not stored, so the next start has
            // to look again to offer it.
            Some(false) => self.forget(Fact::UpdatesCheckedAt),
            None => {}
        }
    }

    fn fetch(self: &Arc<Self>) {
        let Some(token) = self.go_online(Some(UpdateStage::Downloading)) else {
            return;
        };
        let service = Arc::downgrade(self);
        let progress_token = token.clone();
        let progress: Progress = Box::new(move |percent| {
            if let Some(service) = service.upgrade() {
                service.change(|state| {
                    if !progress_token.is_cancelled() {
                        state.status.progress_percent = Some(percent.min(100));
                    }
                });
            }
        });
        let result = self.source.download(&token, progress);
        self.change(|state| {
            if token.is_cancelled() {
                return;
            }
            state.running = None;
            state.status.progress_percent = None;
            match result {
                Ok(()) => state.status.stage = UpdateStage::Ready,
                Err(problem) => {
                    tracing::warn!(?problem, "could not download the update");
                    state.status.problem = Some(problem);
                    state.status.stage = UpdateStage::Available;
                }
            }
        });
    }

    fn put_in_place(&self) {
        if self.state().status.stage != UpdateStage::Installing {
            return;
        }
        // Read by the next start, to say whether it worked.
        self.remember(Fact::UpdatingFrom, env!("CARGO_PKG_VERSION"));
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let close = {
            let (close, closed) = (self.hooks.close.clone(), closed.clone());
            Box::new(move || {
                closed.store(true, std::sync::atomic::Ordering::SeqCst);
                close();
            })
        };
        let installed = catch_unwind(AssertUnwindSafe(|| self.source.install(close)));
        match installed.unwrap_or(Err(UpdateProblem::InstallFailed)) {
            Ok(()) => (self.hooks.restart)(),
            Err(problem) => {
                tracing::warn!(?problem, "could not install the update");
                if closed.load(std::sync::atomic::Ordering::SeqCst) {
                    // Too late to go on: the overlays are closed. The next
                    // start tells the user what happened.
                    (self.hooks.restart)();
                    return;
                }
                self.forget(Fact::UpdatingFrom);
                self.change(|state| {
                    state.status.problem = Some(problem);
                    state.status.stage = UpdateStage::Ready;
                    if problem == UpdateProblem::AppDisplaced {
                        // There is nothing left that could be replaced.
                        state.status.stage = UpdateStage::Idle;
                        state.status.update = None;
                    }
                });
            }
        }
    }

    fn forget(&self, fact: Fact) {
        (self.hooks.storage)(&mut |storage| {
            if let Err(error) = storage.facts().take(fact) {
                tracing::warn!(error = %error.log_safe(), "could not forget the state of an update");
            }
        });
    }

    fn remember(&self, fact: Fact, value: &str) {
        (self.hooks.storage)(&mut |storage| {
            if let Err(error) = storage.facts().set(fact, value) {
                tracing::warn!(error = %error.log_safe(), "could not note the state of an update");
            }
        });
    }
}

#[cfg(test)]
pub mod testing {
    use std::collections::VecDeque;
    use std::sync::Condvar;

    use super::*;

    type Answer = Result<Option<UpdateDetails>, UpdateProblem>;

    #[derive(Default)]
    struct Script {
        unsupported: bool,
        checks: VecDeque<Answer>,
        downloads: VecDeque<Result<(), UpdateProblem>>,
        installs: VecDeque<(bool, Result<(), UpdateProblem>)>,
        /// Requests that went online, in order.
        online: Vec<&'static str>,
        /// While set, a request waits until it is cancelled or this is unset.
        held: bool,
        /// The next step panics.
        broken: bool,
        /// The request that is waiting because of that.
        waiting: Option<CancelToken>,
    }

    /// An update server in memory. Without a scripted answer it is offline,
    /// like a computer without a network.
    #[derive(Clone, Default)]
    pub struct FakeUpdates(Arc<(Mutex<Script>, Condvar)>);

    impl FakeUpdates {
        fn script(&self) -> MutexGuard<'_, Script> {
            self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub fn without_support() -> Self {
            let source = Self::default();
            source.script().unsupported = true;
            source
        }

        pub fn answer_check(&self, answer: Answer) {
            self.script().checks.push_back(answer);
        }

        pub fn answer_download(&self, answer: Result<(), UpdateProblem>) {
            self.script().downloads.push_back(answer);
        }

        /// `closes` is whether the installer gets as far as closing the app.
        pub fn answer_install(&self, closes: bool, answer: Result<(), UpdateProblem>) {
            self.script().installs.push_back((closes, answer));
        }

        pub fn hold(&self, held: bool) {
            self.script().held = held;
            self.0.1.notify_all();
        }

        pub fn break_next(&self) {
            self.script().broken = true;
        }

        fn may_panic(&self) {
            let broken = std::mem::take(&mut self.script().broken);
            assert!(!broken, "a step that goes wrong");
        }

        pub fn went_online(&self) -> Vec<&'static str> {
            self.script().online.clone()
        }

        fn go_online(&self, what: &'static str, cancel: &CancelToken) {
            self.script().online.push(what);
            let shared = self.0.clone();
            cancel.on_cancel(move || shared.1.notify_all());
            let mut script = self.script();
            script.waiting = Some(cancel.clone());
            while script.held && !cancel.is_cancelled() {
                let waited = self.0.1.wait_timeout(script, Duration::from_millis(5));
                script = waited.unwrap_or_else(PoisonError::into_inner).0;
            }
            script.waiting = None;
            drop(script);
            self.may_panic();
        }

        /// Whether a request is under way that nobody has cancelled.
        pub fn is_busy(&self) -> bool {
            let waiting = self.script().waiting.clone();
            waiting.is_some_and(|token| !token.is_cancelled())
        }
    }

    impl UpdateSource for FakeUpdates {
        fn supported(&self) -> bool {
            !self.script().unsupported
        }

        fn check(&self, cancel: &CancelToken) -> Answer {
            self.go_online("check", cancel);
            self.script()
                .checks
                .pop_front()
                .unwrap_or(Err(UpdateProblem::Offline))
        }

        fn download(&self, cancel: &CancelToken, progress: Progress) -> Result<(), UpdateProblem> {
            progress(40);
            self.go_online("download", cancel);
            progress(90);
            self.script()
                .downloads
                .pop_front()
                .unwrap_or(Err(UpdateProblem::Offline))
        }

        fn install(&self, close: Box<dyn Fn() + Send + Sync>) -> Result<(), UpdateProblem> {
            self.may_panic();
            let (closes, result) = self
                .script()
                .installs
                .pop_front()
                .unwrap_or((false, Err(UpdateProblem::InstallFailed)));
            if closes {
                close();
            }
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ulo_storage::Storage;

    use super::testing::FakeUpdates;
    use super::*;
    use crate::shortcuts::testing::storage_hook;

    struct Rig {
        service: Arc<UpdateService>,
        source: FakeUpdates,
        storage: Arc<Mutex<Storage>>,
        announced: Receiver<UpdateStatus>,
        closed: Arc<AtomicUsize>,
        restarted: Arc<AtomicUsize>,
    }

    fn version_two() -> Result<Option<UpdateDetails>, UpdateProblem> {
        Ok(Some(UpdateDetails {
            version: "2.0.0".into(),
            notes: Some("Better.".into()),
        }))
    }

    impl Rig {
        /// The user has the switch on; the app does not look by itself.
        fn new(source: FakeUpdates) -> Self {
            let storage = Storage::open_in_memory().expect("open");
            Self::on(source, Arc::new(Mutex::new(storage)), true, false)
        }

        fn on(
            source: FakeUpdates,
            storage: Arc<Mutex<Storage>>,
            allowed: bool,
            by_itself: bool,
        ) -> Self {
            let (sender, announced) = mpsc::channel();
            let sender = Mutex::new(sender);
            let online = source.clone();
            let closed = Arc::new(AtomicUsize::new(0));
            let restarted = Arc::new(AtomicUsize::new(0));
            let count = |counter: &Arc<AtomicUsize>| {
                let counter = counter.clone();
                move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
            };
            let hooks = UpdateHooks {
                storage: storage_hook(storage.clone()),
                announce: Box::new(move |status| {
                    // Work that could still end after this would change it back.
                    assert!(
                        status.stage != UpdateStage::Idle || !online.is_busy(),
                        "idle while a request may still answer"
                    );
                    let _ = sender.lock().expect("sender").send(status.clone());
                }),
                close: Arc::new(count(&closed)),
                restart: Box::new(count(&restarted)),
            };
            let service = UpdateService::start(
                Arc::new(source.clone()),
                hooks,
                allowed,
                by_itself,
                Duration::ZERO,
            )
            .expect("start");
            Self {
                service,
                source,
                storage,
                announced,
                closed,
                restarted,
            }
        }

        fn next(&self) -> UpdateStatus {
            self.announced
                .recv_timeout(Duration::from_secs(10))
                .expect("the status was announced")
        }

        fn wait_for(&self, stage: UpdateStage) -> UpdateStatus {
            loop {
                let status = self.next();
                if status.stage == stage {
                    return status;
                }
            }
        }

        fn silent(&self) {
            let heard = self.announced.recv_timeout(Duration::from_millis(100));
            assert!(heard.is_err(), "unexpected: {heard:?}");
        }

        fn fact(&self, fact: Fact) -> Option<String> {
            let storage = self.storage.lock().expect("storage");
            storage.facts().get(fact).expect("get")
        }

        fn to_ready(&self) {
            self.source.answer_check(version_two());
            self.source.answer_download(Ok(()));
            self.service.check().expect("check");
            self.wait_for(UpdateStage::Available);
            self.service.download().expect("download");
            self.wait_for(UpdateStage::Ready);
        }
    }

    #[test]
    fn after_a_step_that_goes_wrong_the_user_can_try_again() {
        let rig = Rig::new(FakeUpdates::default());
        rig.source.break_next();
        rig.service.check().expect("check");
        let status = rig.wait_for(UpdateStage::Idle);
        assert!(status.problem.is_some());

        rig.source.answer_check(version_two());
        rig.service.check().expect("check again");
        rig.wait_for(UpdateStage::Available);
        rig.source.break_next();
        rig.service.download().expect("download");
        let status = rig.wait_for(UpdateStage::Available);
        assert!(status.problem.is_some());
        assert_eq!(status.progress_percent, None);

        rig.source.answer_download(Ok(()));
        rig.service.download().expect("download again");
        rig.wait_for(UpdateStage::Ready);
        rig.source.break_next();
        rig.service.install().expect("install");
        let status = rig.wait_for(UpdateStage::Ready);
        assert_eq!(status.problem, Some(UpdateProblem::InstallFailed));
        assert_eq!(rig.fact(Fact::UpdatingFrom), None);
    }

    #[test]
    fn from_the_first_look_to_the_restart() {
        let rig = Rig::new(FakeUpdates::default());
        rig.source.answer_check(version_two());
        let status = rig.service.check().expect("check");
        assert_eq!(status.stage, UpdateStage::Checking);
        assert_eq!(rig.next().stage, UpdateStage::Checking);
        let found = rig.next();
        assert_eq!(found.stage, UpdateStage::Available);
        assert_eq!(found.update.as_ref().expect("update").version, "2.0.0");
        assert!(found.checked_at.is_some());

        // Nothing is downloaded on its own account.
        rig.silent();
        assert_eq!(rig.source.went_online(), ["check"]);

        rig.source.answer_download(Ok(()));
        rig.service.download().expect("download");
        assert_eq!(rig.next().stage, UpdateStage::Downloading);
        assert_eq!(rig.next().progress_percent, Some(40));
        assert_eq!(rig.next().progress_percent, Some(90));
        let ready = rig.next();
        assert_eq!(ready.stage, UpdateStage::Ready);
        assert_eq!(ready.progress_percent, None);

        // Nor is it installed.
        rig.silent();
        assert_eq!(rig.closed.load(Ordering::SeqCst), 0);

        rig.source.answer_install(false, Ok(()));
        rig.service.install().expect("install");
        rig.wait_for(UpdateStage::Installing);
        while rig.restarted.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        assert_eq!(
            rig.fact(Fact::UpdatingFrom).as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn no_newer_version_is_remembered_as_an_answer() {
        let rig = Rig::new(FakeUpdates::default());
        rig.source.answer_check(Ok(None));
        rig.service.check().expect("check");
        let status = rig.wait_for(UpdateStage::Idle);
        assert_eq!((status.update, status.problem), (None, None));
        let at = status.checked_at.expect("time");
        // Written just after the announcement.
        while rig.fact(Fact::UpdatesCheckedAt).is_none() {
            std::thread::yield_now();
        }

        // The next start knows, and so does not look again right away.
        let again = Rig::on(rig.source.clone(), rig.storage.clone(), true, true);
        assert_eq!(again.service.status().checked_at, Some(at));
        again.silent();
        assert_eq!(rig.source.went_online(), ["check"]);
    }

    #[test]
    fn a_version_that_was_found_is_offered_again_after_a_restart_or_the_switch() {
        let rig = Rig::new(FakeUpdates::default());
        rig.source.answer_check(Ok(None));
        rig.service.check().expect("check");
        rig.wait_for(UpdateStage::Idle);
        rig.source.answer_check(version_two());
        rig.service.check().expect("check");
        rig.wait_for(UpdateStage::Available);

        let forgotten = Instant::now();
        while rig.fact(Fact::UpdatesCheckedAt).is_some() {
            assert!(forgotten.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
        rig.source.answer_check(version_two());
        let again = Rig::on(rig.source.clone(), rig.storage.clone(), true, true);
        assert_eq!(
            again.wait_for(UpdateStage::Available).update,
            version_two().expect("found")
        );

        // Off and on again: it does not claim that there is nothing newer.
        again.service.set_allowed(false);
        let off = again.wait_for(UpdateStage::Idle);
        assert_eq!((off.update, off.checked_at), (None, None));
        rig.source.answer_check(version_two());
        again.service.set_allowed(true);
        again.wait_for(UpdateStage::Available);
    }

    #[test]
    fn a_look_the_user_asked_for_says_why_it_failed() {
        let rig = Rig::new(FakeUpdates::default());
        rig.service.check().expect("check");
        let status = rig.wait_for(UpdateStage::Idle);
        assert_eq!(status.problem, Some(UpdateProblem::Offline));
        assert_eq!(status.checked_at, None);

        // Asking again clears it. A version found earlier is not forgotten.
        rig.source.answer_check(version_two());
        assert_eq!(rig.service.check().expect("check").problem, None);
        rig.wait_for(UpdateStage::Available);
        rig.service.check().expect("check");
        let status = rig.wait_for(UpdateStage::Available);
        assert_eq!(status.problem, Some(UpdateProblem::Offline));
        assert!(status.update.is_some());
    }

    #[test]
    fn the_app_looks_by_itself_only_when_it_may() {
        let source = FakeUpdates::default();
        source.answer_check(version_two());
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        let rig = Rig::on(source.clone(), storage, true, false);
        rig.silent();
        assert!(source.went_online().is_empty());

        rig.service.may_look_by_itself();
        // It says nothing before it has found something.
        assert_eq!(rig.next().stage, UpdateStage::Available);
        assert_eq!(source.went_online(), ["check"]);
    }

    #[test]
    fn a_day_that_passed_while_the_computer_slept_counts() {
        let source = FakeUpdates::default();
        source.answer_check(Ok(None));
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        let rig = Rig::on(source.clone(), storage, true, true);
        rig.next();
        rig.silent();
        assert_eq!(source.went_online(), ["check"]);

        // The clock has moved on a day; the thread that waits has not.
        source.answer_check(version_two());
        rig.service.state().status.checked_at = Some(unix_now() - 24 * 60 * 60);
        rig.wait_for(UpdateStage::Available);
    }

    #[test]
    fn being_offline_is_not_reported_when_nobody_asked() {
        let source = FakeUpdates::default();
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        let rig = Rig::on(source.clone(), storage, true, true);
        rig.silent();
        // And it does not try again and again.
        assert_eq!(source.went_online(), ["check"]);
        assert_eq!(rig.service.status().problem, None);
    }

    #[test]
    fn switched_off_nothing_goes_online() {
        let source = FakeUpdates::default();
        source.answer_check(version_two());
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        let rig = Rig::on(source.clone(), storage, false, true);
        let refused = rig.service.check().expect_err("switched off");
        assert_eq!(refused.code, ErrorCode::UpdatesOff);
        rig.silent();
        assert!(source.went_online().is_empty());

        rig.service.set_allowed(true);
        rig.wait_for(UpdateStage::Available);
        rig.service.set_allowed(false);
        let status = rig.next();
        assert_eq!((status.stage, status.update), (UpdateStage::Idle, None));
        assert!(rig.service.download().is_err());
        rig.silent();
        assert_eq!(source.went_online(), ["check"]);
    }

    #[test]
    fn switching_off_breaks_off_what_is_under_way() {
        let rig = Rig::new(FakeUpdates::default());
        rig.source.answer_check(version_two());
        rig.source.hold(true);
        rig.service.check().expect("check");
        while rig.source.went_online().is_empty() {
            std::thread::yield_now();
        }
        rig.service.set_allowed(false);
        assert_eq!(rig.next().stage, UpdateStage::Checking);
        assert_eq!(rig.next().stage, UpdateStage::Idle);
        // The answer that arrives after all is thrown away.
        rig.silent();
        assert_eq!(rig.fact(Fact::UpdatesCheckedAt), None);

        // A download, too.
        rig.source.hold(false);
        rig.service.set_allowed(true);
        rig.source.answer_check(version_two());
        rig.source.answer_download(Ok(()));
        rig.service.check().expect("check");
        rig.wait_for(UpdateStage::Available);
        rig.source.hold(true);
        rig.service.download().expect("download");
        while rig.source.went_online().len() < 3 {
            std::thread::yield_now();
        }
        rig.service.set_allowed(false);
        let status = rig.wait_for(UpdateStage::Idle);
        assert_eq!((status.update, status.progress_percent), (None, None));
        rig.silent();
    }

    #[test]
    fn asking_while_the_app_looks_by_itself_gets_that_answer() {
        let source = FakeUpdates::default();
        source.hold(true);
        source.answer_check(Ok(None));
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        let rig = Rig::on(source.clone(), storage, true, true);
        while source.went_online().is_empty() {
            std::thread::yield_now();
        }
        rig.service.check().expect("check");
        assert_eq!(rig.next().stage, UpdateStage::Checking);
        source.hold(false);
        let status = rig.next();
        assert_eq!((status.stage, status.problem), (UpdateStage::Idle, None));
        rig.silent();
        assert_eq!(source.went_online(), ["check"]);
    }

    #[test]
    fn a_download_that_is_not_genuine_cannot_be_installed() {
        let rig = Rig::new(FakeUpdates::default());
        rig.source.answer_check(version_two());
        rig.source.answer_download(Err(UpdateProblem::NotGenuine));
        rig.service.check().expect("check");
        rig.wait_for(UpdateStage::Available);
        rig.service.download().expect("download");
        let status = rig.wait_for(UpdateStage::Available);
        assert_eq!(status.problem, Some(UpdateProblem::NotGenuine));
        rig.service
            .install()
            .expect("no error, and nothing happens");
        rig.silent();
        assert_eq!(rig.restarted.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_downloaded_update_can_be_installed_offline() {
        let rig = Rig::new(FakeUpdates::default());
        rig.to_ready();
        rig.service.set_allowed(false);
        assert_eq!(rig.service.status().stage, UpdateStage::Ready);
        rig.source.answer_install(false, Ok(()));
        rig.service.install().expect("install");
        rig.wait_for(UpdateStage::Installing);
    }

    #[test]
    fn a_failed_installation_leaves_a_working_app() {
        let rig = Rig::new(FakeUpdates::default());
        rig.to_ready();

        // Failed before the overlays were closed: the app goes on.
        rig.source
            .answer_install(false, Err(UpdateProblem::InstallFailed));
        rig.service.install().expect("install");
        rig.wait_for(UpdateStage::Installing);
        let status = rig.wait_for(UpdateStage::Ready);
        assert_eq!(status.problem, Some(UpdateProblem::InstallFailed));
        assert_eq!(rig.fact(Fact::UpdatingFrom), None);
        assert_eq!(rig.closed.load(Ordering::SeqCst), 0);
        assert_eq!(rig.restarted.load(Ordering::SeqCst), 0);

        // Failed after: it starts anew, and that start says so.
        rig.source
            .answer_install(true, Err(UpdateProblem::InstallFailed));
        rig.service.install().expect("install");
        while rig.restarted.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        assert_eq!(rig.closed.load(Ordering::SeqCst), 1);
        let next = Rig::on(rig.source.clone(), rig.storage.clone(), true, false);
        assert!(next.service.follows_an_update());
        assert_eq!(
            next.service.status().problem,
            Some(UpdateProblem::InstallFailed)
        );
        // Once.
        let later = Rig::on(rig.source.clone(), rig.storage.clone(), true, false);
        assert!(!later.service.follows_an_update());
    }

    #[test]
    fn an_app_that_lost_its_place_is_not_offered_the_installation_again() {
        let rig = Rig::new(FakeUpdates::default());
        rig.to_ready();
        rig.service.may_look_by_itself();
        rig.source
            .answer_install(false, Err(UpdateProblem::AppDisplaced));
        rig.service.install().expect("install");
        rig.wait_for(UpdateStage::Installing);
        let status = rig.wait_for(UpdateStage::Idle);
        assert_eq!(status.problem, Some(UpdateProblem::AppDisplaced));
        assert_eq!(status.update, None);
        assert_eq!(rig.restarted.load(Ordering::SeqCst), 0);

        // The warning stays, whatever the user or the clock does.
        rig.service.state().status.checked_at = None;
        rig.service.check().expect("check");
        rig.service.set_allowed(false);
        rig.service.set_allowed(true);
        rig.silent();
        assert_eq!(
            rig.service.status().problem,
            Some(UpdateProblem::AppDisplaced)
        );
        assert_eq!(rig.source.went_online(), ["check", "download"]);
    }

    #[test]
    fn the_first_start_of_a_new_version_knows_the_old_one() {
        let storage = Storage::open_in_memory().expect("open");
        storage
            .facts()
            .set(Fact::UpdatingFrom, "0.0.1")
            .expect("set");
        let rig = Rig::on(
            FakeUpdates::default(),
            Arc::new(Mutex::new(storage)),
            true,
            false,
        );
        assert!(rig.service.follows_an_update());
        assert_eq!(rig.service.status().updated_from.as_deref(), Some("0.0.1"));
        assert_eq!(rig.fact(Fact::UpdatingFrom), None);
    }

    #[test]
    fn a_build_without_a_key_never_goes_online() {
        let source = FakeUpdates::without_support();
        let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
        let rig = Rig::on(source.clone(), storage, true, true);
        assert!(!rig.service.status().supported);
        let refused = rig.service.check().expect_err("not supported");
        assert_eq!(refused.code, ErrorCode::Unsupported);
        rig.silent();
        assert!(source.went_online().is_empty());
    }

    #[test]
    fn a_token_cancelled_early_aborts_late_work() {
        let token = CancelToken::default();
        token.cancel();
        let aborted = Arc::new(AtomicUsize::new(0));
        let count = aborted.clone();
        token.on_cancel(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(aborted.load(Ordering::SeqCst), 1);
        token.cancel();
        assert_eq!(aborted.load(Ordering::SeqCst), 1);
    }
}
