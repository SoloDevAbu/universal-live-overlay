//! Timing of presented frames, collected without touching the frame path.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// Counters and timings of one presenter. Written from Metal's completion
/// threads, read by benchmarks and, later, by adaptive frame pacing.
#[derive(Debug, Default)]
pub struct PresenterStats {
    received: AtomicU64,
    dropped: AtomicU64,
    failed: AtomicU64,
    timings: Mutex<Timings>,
}

#[derive(Debug, Default)]
struct Timings {
    /// Host time at which the GPU finished each frame.
    completed_at: Vec<f64>,
    /// Seconds from capture to the GPU finishing the frame.
    gpu_latency: Vec<f64>,
    /// Seconds from capture to the frame being on screen, where the system
    /// reported a presentation time.
    present_latency: Vec<f64>,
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
    pub completed_at: Vec<f64>,
    pub gpu_latency: Vec<f64>,
    pub present_latency: Vec<f64>,
}

impl StatsSnapshot {
    /// Frames the GPU finished and handed to the display.
    pub fn presented(&self) -> u64 {
        self.completed_at.len() as u64
    }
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
        let mut timings = self.lock();
        timings.completed_at.push(completed_at);
        timings
            .gpu_latency
            .push((completed_at - captured_at).max(0.0));
    }

    pub(crate) fn frame_on_screen(&self, captured_at: f64, presented_at: f64) {
        self.lock()
            .present_latency
            .push((presented_at - captured_at).max(0.0));
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        let timings = self.lock();
        StatsSnapshot {
            received: self.received.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
            completed_at: timings.completed_at.clone(),
            gpu_latency: timings.gpu_latency.clone(),
            present_latency: timings.present_latency.clone(),
        }
    }

    /// Clears everything, for example after a warm-up period.
    pub fn reset(&self) {
        let mut timings = self.lock();
        *timings = Timings::default();
        self.received.store(0, Ordering::Relaxed);
        self.dropped.store(0, Ordering::Relaxed);
        self.failed.store(0, Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Timings> {
        // The data is plain numbers, so it is still usable after a panic elsewhere.
        self.timings.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
