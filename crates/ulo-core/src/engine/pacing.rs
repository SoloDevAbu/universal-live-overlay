//! Frame pacing: how often an overlay presents, and how far a capture may
//! slow down while its source is not changing.
//!
//! Both types are plain arithmetic on timestamps, so every backend paces the
//! same way and the rules are tested without a clock. A timestamp is a
//! [`Duration`] since any fixed moment of a monotonic clock; only differences
//! matter. Backends own the timers: on macOS a strict dispatch timer, on
//! Windows a waitable timer, never a sleeping thread.

use std::time::Duration;

use crate::refresh::RefreshRate;

/// Limits one overlay to its refresh rate.
///
/// A backend keeps one per connected surface and asks [`FramePacer::admit`]
/// for every frame the capture delivers, before doing any GPU work for that
/// surface. Frames that are not admitted are dropped, never queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePacer {
    interval: Duration,
    next_due: Option<Duration>,
}

impl FramePacer {
    pub const fn new(rate: RefreshRate) -> Self {
        Self {
            interval: rate.frame_interval(),
            next_due: None,
        }
    }

    /// Changes the rate. The next frame is admitted at once.
    pub fn set_rate(&mut self, rate: RefreshRate) {
        let interval = rate.frame_interval();
        if interval != self.interval {
            self.interval = interval;
            self.next_due = None;
        }
    }

    pub const fn interval(&self) -> Duration {
        self.interval
    }

    /// How early a frame may be and still count as on time. Captures deliver
    /// with jitter; without this a 60 FPS source shown at 30 FPS would now and
    /// then skip two frames in a row. It stays well under the frame time of a
    /// 60 FPS source, so it never lets an extra frame through.
    fn tolerance(&self) -> Duration {
        (self.interval / 4).min(Duration::from_millis(4))
    }

    /// Whether the frame that arrived at `now` should be presented.
    pub fn admit(&mut self, now: Duration) -> bool {
        let Some(due) = self.next_due else {
            self.next_due = Some(now + self.interval);
            return true;
        };
        if now + self.tolerance() < due {
            return false;
        }
        // Keep the rhythm while frames arrive on time. After a gap, start a
        // new rhythm from this frame instead of catching up with a burst.
        let next = due + self.interval;
        self.next_due = Some(if next <= now {
            now + self.interval
        } else {
            next
        });
        true
    }

    /// Forgets the rhythm, so the next frame is admitted at once. Call it
    /// when an overlay is shown or unfrozen.
    pub fn reset(&mut self) {
        self.next_due = None;
    }
}

/// How long a source must be unchanged before its capture slows down, and the
/// highest rate allowed from then on. The last step is the floor.
pub const IDLE_STEPS: [(Duration, u32); 3] = [
    (Duration::from_secs(1), 30),
    (Duration::from_secs(3), 15),
    (Duration::from_secs(10), 5),
];

/// Adaptive slowdown of one capture session.
///
/// While the source changes, the session captures at the rate its overlays
/// demand. Once the source has been still for a while the allowed rate drops
/// in the steps of [`IDLE_STEPS`], and the first change brings it straight
/// back. The cost is that this first change can be seen up to one slow
/// interval late.
///
/// A backend applies the result wherever a still source costs something:
/// a capture that keeps delivering unchanged frames, a polling timer, or the
/// state that keeps the system from throttling the app. Where the system
/// already stays silent while nothing changes, there is nothing to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdaptiveRate {
    demand: RefreshRate,
    enabled: bool,
    last_change: Option<Duration>,
}

impl AdaptiveRate {
    pub const fn new(demand: RefreshRate, enabled: bool) -> Self {
        Self {
            demand,
            enabled,
            last_change: None,
        }
    }

    /// Takes the session's new demand and whether slowing down is allowed.
    pub fn configure(&mut self, demand: RefreshRate, enabled: bool) {
        self.demand = demand;
        self.enabled = enabled;
    }

    /// The source showed new content at `now`.
    pub fn note_change(&mut self, now: Duration) {
        self.last_change = Some(now);
    }

    /// Highest capture rate that is useful at `now`, in frames per second.
    pub fn fps(&self, now: Duration) -> u32 {
        let full = self.demand.fps();
        let (true, Some(last_change)) = (self.enabled, self.last_change) else {
            return full;
        };
        let still_for = now.saturating_sub(last_change);
        IDLE_STEPS
            .iter()
            .rev()
            .find(|(after, _)| still_for >= *after)
            .map_or(full, |(_, cap)| full.min(*cap))
    }

    /// Shortest useful time between two captured frames at `now`.
    pub fn capture_interval(&self, now: Duration) -> Duration {
        Duration::from_nanos(1_000_000_000 / u64::from(self.fps(now)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presents a source that delivers a frame every `every` for `total`,
    /// with each frame shifted by the matching entry of `jitter_us`.
    fn admitted(rate: RefreshRate, every: Duration, total: Duration, jitter_us: &[i64]) -> u32 {
        let mut pacer = FramePacer::new(rate);
        let mut count = 0;
        let mut index = 0u32;
        loop {
            let ideal = every * index;
            if ideal >= total {
                return count;
            }
            let jitter = jitter_us[index as usize % jitter_us.len()];
            let now = Duration::from_micros((ideal.as_micros() as i64 + jitter).max(0) as u64);
            if pacer.admit(now) {
                count += 1;
            }
            index += 1;
        }
    }

    const SOURCE_60: Duration = Duration::from_micros(16_667);

    #[test]
    fn a_source_at_the_overlays_rate_is_shown_in_full() {
        let second = Duration::from_secs(1);
        assert_eq!(admitted(RefreshRate::Fps60, SOURCE_60, second, &[0]), 60);
    }

    #[test]
    fn a_faster_source_is_thinned_to_the_overlays_rate() {
        let second = Duration::from_secs(1);
        assert_eq!(admitted(RefreshRate::Fps30, SOURCE_60, second, &[0]), 30);
        assert_eq!(admitted(RefreshRate::Fps15, SOURCE_60, second, &[0]), 15);
    }

    #[test]
    fn jitter_does_not_cost_frames() {
        let second = Duration::from_secs(1);
        let jitter = [0, -1500, 900, -2000, 1800, -300, 2000];
        assert_eq!(admitted(RefreshRate::Fps60, SOURCE_60, second, &jitter), 60);
        assert_eq!(admitted(RefreshRate::Fps30, SOURCE_60, second, &jitter), 30);
        assert_eq!(admitted(RefreshRate::Fps15, SOURCE_60, second, &jitter), 15);
    }

    #[test]
    fn a_slower_source_is_never_held_back() {
        let second = Duration::from_secs(1);
        let source_10 = Duration::from_millis(100);
        assert_eq!(admitted(RefreshRate::Fps60, source_10, second, &[0]), 10);
        assert_eq!(admitted(RefreshRate::Fps15, source_10, second, &[0]), 10);
    }

    #[test]
    fn a_gap_is_not_followed_by_a_burst() {
        let mut pacer = FramePacer::new(RefreshRate::Fps30);
        assert!(pacer.admit(Duration::ZERO));
        // Five seconds of silence, then frames 1 ms apart.
        let resume = Duration::from_secs(5);
        assert!(pacer.admit(resume));
        assert!(!pacer.admit(resume + Duration::from_millis(1)));
        assert!(!pacer.admit(resume + Duration::from_millis(2)));
        assert!(pacer.admit(resume + Duration::from_millis(34)));
    }

    #[test]
    fn a_new_rate_or_a_reset_admits_the_next_frame() {
        let mut pacer = FramePacer::new(RefreshRate::Fps15);
        assert!(pacer.admit(Duration::ZERO));
        assert!(!pacer.admit(Duration::from_millis(5)));
        pacer.reset();
        assert!(pacer.admit(Duration::from_millis(6)));

        pacer.set_rate(RefreshRate::Fps15);
        assert!(
            !pacer.admit(Duration::from_millis(7)),
            "same rate keeps the rhythm"
        );
        pacer.set_rate(RefreshRate::Fps60);
        assert!(pacer.admit(Duration::from_millis(8)));
        assert_eq!(pacer.interval(), RefreshRate::Fps60.frame_interval());
    }

    #[test]
    fn a_still_source_slows_down_in_steps_and_recovers_at_once() {
        let mut rate = AdaptiveRate::new(RefreshRate::Fps60, true);
        let at = Duration::from_secs;
        assert_eq!(rate.fps(at(100)), 60, "nothing seen yet");
        rate.note_change(at(100));
        assert_eq!(rate.fps(at(100) + Duration::from_millis(999)), 60);
        assert_eq!(rate.fps(at(101)), 30);
        assert_eq!(rate.fps(at(103)), 15);
        assert_eq!(rate.fps(at(110)), 5);
        assert_eq!(rate.fps(at(10_000)), 5);
        assert_eq!(rate.capture_interval(at(110)), Duration::from_millis(200));

        rate.note_change(at(10_000));
        assert_eq!(rate.fps(at(10_000)), 60);
    }

    #[test]
    fn slowing_down_never_raises_a_low_demand() {
        let mut rate = AdaptiveRate::new(RefreshRate::Fps15, true);
        rate.note_change(Duration::ZERO);
        assert_eq!(rate.fps(Duration::from_secs(2)), 15);
        assert_eq!(rate.fps(Duration::from_secs(60)), 5);
        rate.configure(RefreshRate::Fps30, true);
        assert_eq!(rate.fps(Duration::from_secs(2)), 30);
    }

    #[test]
    fn switched_off_it_always_gives_the_demand() {
        let mut rate = AdaptiveRate::new(RefreshRate::Fps60, false);
        rate.note_change(Duration::ZERO);
        assert_eq!(rate.fps(Duration::from_secs(3600)), 60);
        assert_eq!(
            rate.capture_interval(Duration::ZERO),
            Duration::from_nanos(16_666_666)
        );
    }

    #[test]
    fn a_clock_that_reads_earlier_than_the_last_change_is_harmless() {
        let mut rate = AdaptiveRate::new(RefreshRate::Fps60, true);
        rate.note_change(Duration::from_secs(10));
        assert_eq!(rate.fps(Duration::from_secs(5)), 60);
    }
}
