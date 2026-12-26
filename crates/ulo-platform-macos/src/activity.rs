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

/// Marks the calling thread as doing work the user is watching. Threads that
/// pace or draw frames need this: at the default class macOS may delay their
/// timers by tens of milliseconds, which shows as stutter.
pub(crate) fn mark_thread_user_interactive() {
    // SAFETY: changes only the calling thread's scheduling class. A failure
    // leaves the thread as it was, which is safe, only slower.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}
