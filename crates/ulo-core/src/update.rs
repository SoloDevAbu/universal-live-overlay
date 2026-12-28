//! What the frontend is told about new versions of the app, and when the app
//! may look for one by itself. The work is done in the app crate.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Seconds between two looks for a new version that the app makes by itself.
pub const CHECK_INTERVAL: i64 = 24 * 60 * 60;
/// Seconds until the next try after a look that failed, for example because
/// the computer was offline.
pub const RETRY_INTERVAL: i64 = 4 * 60 * 60;

/// How far an update is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum UpdateStage {
    /// Nothing is going on. No newer version is known of.
    #[default]
    Idle,
    Checking,
    /// There is a newer version. Nothing has been downloaded.
    Available,
    Downloading,
    /// Downloaded and found to be genuine. Installing it needs no network.
    Ready,
    /// The app is about to close.
    Installing,
}

/// Why the last step did not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum UpdateProblem {
    /// The server could not be reached.
    Offline,
    /// The server answered with something the app cannot use.
    BadAnswer,
    /// The download is not signed by the maker of the app, or for another
    /// version than the server said. It was thrown away.
    NotGenuine,
    /// The new version could not be put in place of this one.
    InstallFailed,
    /// That, and this version could not be put back either (macOS). It runs
    /// on until it is quit; a copy of it lies beside its place or in the
    /// user's home folder, with "(previous version)" in its name.
    AppDisplaced,
}

/// A version newer than the one that runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDetails {
    pub version: String,
    /// What is new, as plain text from the maker of the app.
    pub notes: Option<String>,
}

/// Result of the update commands and payload of [`UPDATES_CHANGED_EVENT`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// Whether this build can look for updates at all. A build without the
    /// key that updates are signed with cannot, and never goes online.
    pub supported: bool,
    pub stage: UpdateStage,
    /// The newer version, from [`UpdateStage::Available`] on.
    pub update: Option<UpdateDetails>,
    /// How much is downloaded, when the server said how much there is.
    pub progress_percent: Option<u8>,
    pub problem: Option<UpdateProblem>,
    /// Unix time in seconds of the last look that got an answer.
    #[ts(type = "number | null")]
    pub checked_at: Option<i64>,
    /// The version that ran before, in the first run after an update.
    pub updated_from: Option<String>,
}

/// Name of the event that carries the [`UpdateStatus`] after it changed.
pub const UPDATES_CHANGED_EVENT: &str = "updates:changed";

/// Seconds until the app should look for a new version by itself, `0` for
/// now. `answered_at` is when a look last got an answer, `failed_at` when one
/// last failed since then.
pub fn next_check_in(now: i64, answered_at: Option<i64>, failed_at: Option<i64>) -> i64 {
    let wait = |since: i64, interval: i64| {
        // A time in the future means the clock was changed. It must not
        // keep the app from looking until then.
        if since > now {
            0
        } else {
            (interval - (now - since)).max(0)
        }
    };
    let regular = answered_at.map_or(0, |at| wait(at, CHECK_INTERVAL));
    let retry = failed_at.map_or(0, |at| wait(at, RETRY_INTERVAL));
    regular.max(retry)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn looks_once_a_day() {
        assert_eq!(next_check_in(NOW, None, None), 0);
        assert_eq!(next_check_in(NOW, Some(NOW), None), CHECK_INTERVAL);
        assert_eq!(
            next_check_in(NOW, Some(NOW - 100), None),
            CHECK_INTERVAL - 100
        );
        assert_eq!(next_check_in(NOW, Some(NOW - CHECK_INTERVAL), None), 0);
        assert_eq!(next_check_in(NOW, Some(0), None), 0);
    }

    #[test]
    fn waits_after_a_failure_also_when_a_look_is_due() {
        assert_eq!(next_check_in(NOW, None, Some(NOW)), RETRY_INTERVAL);
        assert_eq!(
            next_check_in(NOW, Some(0), Some(NOW - 60)),
            RETRY_INTERVAL - 60
        );
        assert_eq!(next_check_in(NOW, Some(NOW), Some(NOW)), CHECK_INTERVAL);
    }

    #[test]
    fn a_clock_that_was_wrong_does_not_stop_the_looks() {
        assert_eq!(next_check_in(NOW, Some(NOW + 1_000_000), None), 0);
        assert_eq!(next_check_in(NOW, None, Some(NOW + 1_000_000)), 0);
    }
}
