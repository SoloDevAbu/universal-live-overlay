//! Tells macOS that live overlays are time-critical work.

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

/// While this exists, macOS does not put the process into App Nap or
/// coalesce its timers. An application that is not frontmost, which is the
/// normal state of an overlay utility, is otherwise throttled, and overlays
/// stutter. The system may still sleep when idle.
///
/// Hold one while at least one overlay is live and drop it when none is, so
/// an idle application keeps its near-zero background cost.
pub struct LiveActivity {
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl std::fmt::Debug for LiveActivity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveActivity").finish_non_exhaustive()
    }
}

// SAFETY: the token is an opaque object that is only ever handed back to
// `NSProcessInfo`, whose activity methods may be called from any thread.
unsafe impl Send for LiveActivity {}

impl LiveActivity {
    pub fn begin() -> Self {
        let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
            | NSActivityOptions::LatencyCritical;
        let token = NSProcessInfo::processInfo()
            .beginActivityWithOptions_reason(options, &NSString::from_str("Live overlays"));
        Self { token }
    }
}

impl Drop for LiveActivity {
    fn drop(&mut self) {
        // SAFETY: the token came from `beginActivityWithOptions:reason:` on
        // the same process-info object and is ended exactly once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.token) };
    }
}

/// Holds one [`LiveActivity`] for as long as at least one capture session
/// is showing a source that changes, and none otherwise, so an app whose
/// overlays are all hidden, frozen or still costs what an idle app costs.
#[derive(Debug, Default)]
pub(crate) struct ActivityGauge {
    state: std::sync::Mutex<(usize, Option<LiveActivity>)>,
}

impl ActivityGauge {
    fn lock(&self) -> std::sync::MutexGuard<'_, (usize, Option<LiveActivity>)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// One more session needs the system's full attention.
    pub(crate) fn acquire(&self) {
        let mut state = self.lock();
        state.0 += 1;
        if state.1.is_none() {
            state.1 = Some(LiveActivity::begin());
        }
    }

    /// A session that called [`ActivityGauge::acquire`] no longer needs it.
    pub(crate) fn release(&self) {
        let mut state = self.lock();
        state.0 = state.0.saturating_sub(1);
        if state.0 == 0 {
            state.1 = None;
        }
    }

    /// Whether the activity is held right now.
    pub(crate) fn held(&self) -> bool {
        self.lock().1.is_some()
    }
}
