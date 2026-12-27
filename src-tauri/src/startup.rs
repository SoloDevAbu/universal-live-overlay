//! Starting with the system: the "launch at startup" entry and whether the
//! main window shows when the app was started that way.

use ulo_core::Settings;

/// Passed to the app when the system starts it at sign-in, and never when
/// the user starts it. It tells the two apart, so "start minimized" only
/// hides the window when nobody asked to see it.
pub const AUTOSTART_ARGUMENT: &str = "--autostart";

/// The system's "start this app at sign-in" entry. The app uses the
/// autostart plugin; tests use a stand-in.
pub trait AutoLaunch: Send + Sync {
    fn is_enabled(&self) -> Result<bool, AutoLaunchFailed>;
    fn set(&self, enabled: bool) -> Result<(), AutoLaunchFailed>;
}

/// The system did not let the app read or change its startup entry. Carries
/// no detail: the system's message names the app's path, which contains the
/// user name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoLaunchFailed;

/// Brings the system's entry and the setting together at a start, and
/// returns what the setting should be afterwards.
///
/// - Both on: the entry is written again. It names the path of the program,
///   and the system only tells us that an entry exists, not where it points;
///   after the app was moved, the old entry would start nothing.
/// - Setting on, entry off or gone: the setting goes off. The usual reason is
///   that the user switched the app off in the system's own list of startup
///   programs, and the app must not switch itself back on.
/// - Setting off, entry on: the entry is removed. The setting is what the
///   user sees in the app.
///
/// Only call this with settings that were really read: with defaults that
/// stand in for an unreadable database it would remove the user's entry.
pub fn reconcile(auto_launch: &dyn AutoLaunch, wanted: bool) -> bool {
    let Ok(enabled) = auto_launch.is_enabled() else {
        // Unknown: nothing is changed on a guess.
        return wanted;
    };
    match (wanted, enabled) {
        (true, false) => false,
        (false, false) => false,
        (wanted, true) => {
            if auto_launch.set(wanted).is_err() {
                tracing::warn!(wanted, "could not update the startup entry");
            }
            wanted
        }
    }
}

/// Whether the main window stays hidden at this start.
///
/// The arguments are taken as the system gives them: one that is not valid
/// Unicode must not stop the app from starting.
pub fn starts_hidden(
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
    settings: &Settings,
) -> bool {
    settings.start_minimized
        && arguments
            .into_iter()
            .any(|argument| argument == AUTOSTART_ARGUMENT)
}

#[cfg(test)]
pub mod testing {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// A startup entry in memory. `fail` makes every change fail.
    #[derive(Debug, Clone, Default)]
    pub struct FakeAutoLaunch {
        pub enabled: Arc<AtomicBool>,
        pub fail: Arc<AtomicBool>,
        /// How often the entry was written.
        pub writes: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl AutoLaunch for FakeAutoLaunch {
        fn is_enabled(&self) -> Result<bool, AutoLaunchFailed> {
            Ok(self.enabled.load(Ordering::SeqCst))
        }

        fn set(&self, enabled: bool) -> Result<(), AutoLaunchFailed> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(AutoLaunchFailed);
            }
            self.enabled.store(enabled, Ordering::SeqCst);
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::sync::atomic::Ordering;

    use super::testing::FakeAutoLaunch;
    use super::*;

    #[test]
    fn an_entry_the_user_switched_off_in_the_system_stays_off() {
        let entry = FakeAutoLaunch::default();
        assert!(!reconcile(&entry, true), "the setting follows the system");
        assert_eq!(entry.is_enabled(), Ok(false));
        assert!(!reconcile(&entry, false));
        assert_eq!(entry.is_enabled(), Ok(false));
    }

    #[test]
    fn an_entry_without_the_setting_is_removed() {
        let entry = FakeAutoLaunch::default();
        entry.set(true).expect("enable");
        assert!(!reconcile(&entry, false));
        assert_eq!(entry.is_enabled(), Ok(false));
    }

    #[test]
    fn an_entry_that_is_wanted_is_written_again_for_the_current_path() {
        let entry = FakeAutoLaunch::default();
        entry.set(true).expect("enable");
        let writes = entry.writes.load(Ordering::SeqCst);
        assert!(reconcile(&entry, true));
        assert_eq!(entry.is_enabled(), Ok(true));
        assert_eq!(entry.writes.load(Ordering::SeqCst), writes + 1);
    }

    #[test]
    fn a_refusal_is_survived() {
        let entry = FakeAutoLaunch::default();
        entry.set(true).expect("enable");
        entry.fail.store(true, Ordering::SeqCst);
        assert!(!reconcile(&entry, false));
        assert_eq!(entry.is_enabled(), Ok(true));
    }

    #[test]
    fn the_window_hides_only_for_a_start_by_the_system_with_the_setting_on() {
        let on = Settings {
            start_minimized: true,
            ..Settings::default()
        };
        let off = Settings::default();
        let by_system = || vec![OsString::from("app"), OsString::from(AUTOSTART_ARGUMENT)];
        let by_user = || vec![OsString::from("app")];
        assert!(starts_hidden(by_system(), &on));
        assert!(!starts_hidden(by_user(), &on));
        assert!(!starts_hidden(by_system(), &off));
        assert!(!starts_hidden(by_user(), &off));
    }

    #[test]
    fn an_argument_that_is_not_unicode_is_passed_over() {
        #[cfg(unix)]
        let broken = {
            use std::os::unix::ffi::OsStringExt as _;
            OsString::from_vec(vec![0x66, 0xff, 0x6f])
        };
        #[cfg(windows)]
        let broken = {
            use std::os::windows::ffi::OsStringExt as _;
            OsString::from_wide(&[0x66, 0xd800, 0x6f])
        };
        let on = Settings {
            start_minimized: true,
            ..Settings::default()
        };
        assert!(!starts_hidden(vec![broken.clone()], &on));
        assert!(starts_hidden(
            vec![broken, OsString::from(AUTOSTART_ARGUMENT)],
            &on
        ));
    }
}
