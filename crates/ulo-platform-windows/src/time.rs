//! Timestamps on the clock that Windows Graphics Capture stamps frames with.

use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

const TICKS_PER_SECOND: i128 = 10_000_000;

/// A point in time in 100-nanosecond units since the system started, read from
/// the performance counter. Capture frames carry the same clock, so the
/// difference between two values is a real duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct QpcTime(i64);

impl QpcTime {
    /// The current time.
    pub fn now() -> Self {
        static FREQUENCY: OnceLock<i64> = OnceLock::new();
        let frequency = *FREQUENCY.get_or_init(|| {
            let mut value = 0i64;
            // SAFETY: the pointer is valid for the call. The call cannot fail on
            // Windows XP or later.
            let _ = unsafe { QueryPerformanceFrequency(&mut value) };
            value.max(1)
        });
        let mut counter = 0i64;
        // SAFETY: as above.
        let _ = unsafe { QueryPerformanceCounter(&mut counter) };
        let ticks = i128::from(counter) * TICKS_PER_SECOND / i128::from(frequency);
        Self(i64::try_from(ticks).unwrap_or(i64::MAX))
    }

    /// Builds a value from 100-nanosecond units since system start.
    pub const fn from_ticks(ticks: i64) -> Self {
        Self(ticks)
    }

    /// 100-nanosecond units since system start.
    pub const fn ticks(self) -> i64 {
        self.0
    }

    /// Time from `earlier` to `self`, or zero when `earlier` is later.
    pub fn saturating_since(self, earlier: Self) -> Duration {
        let ticks = self.0.saturating_sub(earlier.0).max(0).unsigned_abs();
        Duration::from_nanos(ticks.saturating_mul(100))
    }

    /// The time `duration` after `self`.
    pub fn saturating_add(self, duration: Duration) -> Self {
        let ticks = i64::try_from(duration.as_nanos() / 100).unwrap_or(i64::MAX);
        Self(self.0.saturating_add(ticks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_moves_forward() {
        let first = QpcTime::now();
        std::thread::sleep(Duration::from_millis(5));
        let second = QpcTime::now();
        assert!(second.saturating_since(first) >= Duration::from_millis(4));
        assert_eq!(first.saturating_since(second), Duration::ZERO);
    }

    #[test]
    fn adding_a_duration_round_trips() {
        let start = QpcTime::from_ticks(1_000);
        let later = start.saturating_add(Duration::from_millis(2));
        assert_eq!(later.ticks(), 21_000);
        assert_eq!(later.saturating_since(start), Duration::from_millis(2));
    }
}
