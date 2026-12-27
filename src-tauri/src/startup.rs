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

/// Makes the system's entry match the setting. They drift apart when the
/// user removes the entry in the system's own settings, or restores a
/// database from another computer. The setting is what the user sees in the
/// app, so it wins.
pub fn reconcile(auto_launch: &dyn AutoLaunch, wanted: bool) {
    match auto_launch.is_enabled() {
        Ok(enabled) if enabled == wanted => {}
        // Unknown counts as different: setting it again does no harm.
        Ok(_) | Err(AutoLaunchFailed) => {
            if auto_launch.set(wanted).is_err() {
                tracing::warn!(
                    wanted,
                    "could not bring the startup entry in line with the setting"
                );
            }
        }
    }
}

/// Whether the main window stays hidden at this start.
pub fn starts_hidden(arguments: impl IntoIterator<Item = String>, settings: &Settings) -> bool {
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
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::testing::FakeAutoLaunch;
    use super::*;

    #[test]
    fn the_entry_follows_the_setting_in_both_directions() {
        let entry = FakeAutoLaunch::default();
        reconcile(&entry, true);
        assert_eq!(entry.is_enabled(), Ok(true));
        reconcile(&entry, true);
        assert_eq!(entry.is_enabled(), Ok(true));
        reconcile(&entry, false);
        assert_eq!(entry.is_enabled(), Ok(false));
    }

    #[test]
    fn a_refusal_is_survived() {
        let entry = FakeAutoLaunch::default();
        entry.fail.store(true, Ordering::SeqCst);
        reconcile(&entry, true);
        assert_eq!(entry.is_enabled(), Ok(false));
    }

    #[test]
    fn the_window_hides_only_for_a_start_by_the_system_with_the_setting_on() {
        let on = Settings {
            start_minimized: true,
            ..Settings::default()
        };
        let off = Settings::default();
        let by_system = || vec!["app".to_owned(), AUTOSTART_ARGUMENT.to_owned()];
        let by_user = || vec!["app".to_owned()];
        assert!(starts_hidden(by_system(), &on));
        assert!(!starts_hidden(by_user(), &on));
        assert!(!starts_hidden(by_system(), &off));
        assert!(!starts_hidden(by_user(), &off));
    }
}
