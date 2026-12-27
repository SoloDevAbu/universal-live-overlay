//! Timing of presented frames, collected without touching the frame path.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// Timings kept per presenter: the most recent frames only, so an overlay
/// that runs for days uses a fixed amount of memory. About 34 seconds at 60 FPS.
pub const TIMING_WINDOW: usize = 2048;

/// Counters and timings of one presenter. Written from Metal's completion
/// threads, read by benchmarks and, later, by adaptive frame pacing.
#[derive(Debug, Default)]
pub struct PresenterStats {
    received: AtomicU64,
    dropped: AtomicU64,
    failed: AtomicU64,
    released: AtomicU64,
    presented: AtomicU64,
    timings: Mutex<Timings>,
}

#[derive(Debug, Default)]
struct Timings {
    /// Host time at which the GPU finished each frame.
    completed_at: VecDeque<f64>,
    /// Seconds from capture to the GPU finishing the frame.
    gpu_latency: VecDeque<f64>,
    /// Seconds from capture to the frame being on screen, where the system
    /// reported a presentation time.
    present_latency: VecDeque<f64>,
    /// Seconds spent waiting for the layer to hand out a drawable.
    drawable_wait: VecDeque<f64>,
}

fn push_bounded(window: &mut VecDeque<f64>, value: f64) {
    if window.len() == TIMING_WINDOW {
        window.pop_front();
    }
    window.push_back(value);
}

/// A copy of the statistics at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatsSnapshot {
    /// Frames handed to the presenter.
    pub received: u64,
    /// Frames skipped because the GPU or the display was still busy.
    pub dropped: u64,
    /// Frames the GPU reported an error for.
    pub failed: u64,
    /// Frames the GPU finished and handed to the display.
    pub presented: u64,
    /// Drawables the display system has reported back as shown or discarded.
    pub released: u64,
    /// The timing lists hold the most recent [`TIMING_WINDOW`] frames, oldest first.
    pub completed_at: Vec<f64>,
    pub gpu_latency: Vec<f64>,
    pub present_latency: Vec<f64>,
    /// Seconds each presented frame waited for a free drawable. Long waits
    /// mean the display, not the pipeline, limits the frame rate.
    pub drawable_wait: Vec<f64>,
}

impl PresenterStats {
    pub(crate) fn frame_received(&self) {
        self.received.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn frame_dropped(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn frame_failed(&self) {
        self.failed.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn frame_completed(&self, captured_at: f64, completed_at: f64) {
        self.presented.fetch_add(1, Ordering::Relaxed);
        let mut timings = self.lock();
        push_bounded(&mut timings.completed_at, completed_at);
        push_bounded(
            &mut timings.gpu_latency,
            (completed_at - captured_at).max(0.0),
        );
    }

    pub(crate) fn drawable_released(&self) {
        self.released.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn drawable_waited(&self, seconds: f64) {
        push_bounded(&mut self.lock().drawable_wait, seconds);
    }

    pub(crate) fn frame_on_screen(&self, captured_at: f64, presented_at: f64) {
        push_bounded(
            &mut self.lock().present_latency,
            (presented_at - captured_at).max(0.0),
        );
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        let timings = self.lock();
        StatsSnapshot {
            received: self.received.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            presented: self.presented.load(Ordering::Relaxed),
            released: self.released.load(Ordering::Relaxed),
            completed_at: timings.completed_at.iter().copied().collect(),
            gpu_latency: timings.gpu_latency.iter().copied().collect(),
            present_latency: timings.present_latency.iter().copied().collect(),
            drawable_wait: timings.drawable_wait.iter().copied().collect(),
        }
    }

    /// Clears everything, for example after a warm-up period.
    pub fn reset(&self) {
        let mut timings = self.lock();
        *timings = Timings::default();
        self.received.store(0, Ordering::Relaxed);
        self.dropped.store(0, Ordering::Relaxed);
        self.failed.store(0, Ordering::Relaxed);
        self.presented.store(0, Ordering::Relaxed);
        self.released.store(0, Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Timings> {
        // The data is plain numbers, so it is still usable after a panic elsewhere.
        self.timings.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timings_keep_only_the_most_recent_window() {
        let stats = PresenterStats::default();
        let frames = TIMING_WINDOW as u64 + 500;
        for frame in 0..frames {
            stats.frame_received();
            stats.frame_completed(frame as f64, frame as f64 + 0.25);
            stats.frame_on_screen(frame as f64, frame as f64 + 0.5);
        }
        let snapshot = stats.snapshot();
        assert_eq!((snapshot.received, snapshot.presented), (frames, frames));
        assert_eq!(snapshot.completed_at.len(), TIMING_WINDOW);
        assert_eq!(snapshot.gpu_latency.len(), TIMING_WINDOW);
        assert_eq!(snapshot.present_latency.len(), TIMING_WINDOW);
        // Oldest entries were discarded, newest kept, order preserved.
        assert_eq!(snapshot.completed_at[0], 500.25);
        assert_eq!(snapshot.completed_at.last(), Some(&(frames as f64 - 0.75)));
        assert!(snapshot.gpu_latency.iter().all(|l| *l == 0.25));
    }

    #[test]
    fn reset_clears_counters_and_timings() {
        let stats = PresenterStats::default();
        stats.frame_received();
        stats.frame_dropped();
        stats.frame_failed();
        stats.frame_completed(1.0, 2.0);
        stats.reset();
        assert_eq!(stats.snapshot(), StatsSnapshot::default());
    }

    #[test]
    fn a_completion_before_the_capture_time_counts_as_zero_latency() {
        let stats = PresenterStats::default();
        stats.frame_completed(2.0, 1.0);
        assert_eq!(stats.snapshot().gpu_latency, vec![0.0]);
    }
}
