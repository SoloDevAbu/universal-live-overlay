//! A frame source that needs no permission and no display content.
//!
//! It produces IOSurface-backed frames exactly like ScreenCaptureKit does, so
//! everything after the source (texture wrapping, drawing, presenting) is the
//! real path. Used by tests and benchmarks on machines where screen capture
//! is not possible, such as hosted CI runners.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ulo_core::Size;

use crate::MacError;
use crate::frame::{BYTES_PER_PIXEL, Frame, Surface, host_time_now};

/// Surfaces the source cycles through. They are drawn once, up front, so
/// producing a frame costs no CPU work and the measurement shows the
/// pipeline, not the generator.
const POOL_SIZE: usize = 4;

/// A deterministic BGRA test image: colour bars over a gradient, with a white
/// block whose position depends on `phase` so consecutive frames differ.
pub fn test_pattern(size: Size, phase: u32) -> Vec<u8> {
    const BARS: [[u8; 3]; 8] = [
        [255, 255, 255],
        [0, 255, 255],
        [255, 255, 0],
        [0, 255, 0],
        [255, 0, 255],
        [0, 0, 255],
        [255, 0, 0],
        [0, 0, 0],
    ];
    let (width, height) = (size.width as usize, size.height as usize);
    let mut pixels = vec![0u8; width * height * BYTES_PER_PIXEL];
    let block = (width / 8).max(1);
    let block_x = (phase as usize * block) % width.max(1);
    for y in 0..height {
        for x in 0..width {
            let [b, g, r] = if y < height / 2 {
                BARS[(x * BARS.len() / width).min(BARS.len() - 1)]
            } else if y < height * 3 / 4 {
                [
                    (x * 255 / width.max(1)) as u8,
                    (y * 255 / height.max(1)) as u8,
                    128,
                ]
            } else if x >= block_x && x < block_x + block {
                [255, 255, 255]
            } else {
                [32, 32, 32]
            };
            let offset = (y * width + x) * BYTES_PER_PIXEL;
            pixels[offset..offset + BYTES_PER_PIXEL].copy_from_slice(&[b, g, r, 255]);
        }
    }
    pixels
}

/// Creates one frame holding [`test_pattern`].
pub fn pattern_frame(size: Size, phase: u32) -> Result<Frame, MacError> {
    let surface = Surface::new_bgra(size)?;
    surface.write_bgra(&test_pattern(size, phase))?;
    Ok(Frame::new(surface, host_time_now(), u64::from(phase)))
}

/// Generates frames at a fixed rate on its own thread until dropped.
#[derive(Debug)]
pub struct SyntheticSource {
    /// Worst lateness of the pacing timer, in microseconds.
    worst_late_micros: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SyntheticSource {
    /// Starts delivering frames of `size` to `sink`, `frames_per_second`
    /// times a second. The sink runs on the source's thread, like a
    /// ScreenCaptureKit sample handler.
    pub fn start(
        size: Size,
        frames_per_second: u32,
        mut sink: impl FnMut(Frame) + Send + 'static,
    ) -> Result<Self, MacError> {
        if frames_per_second == 0 {
            return Err(MacError::EmptySize);
        }
        let mut pool = Vec::with_capacity(POOL_SIZE);
        for phase in 0..POOL_SIZE as u32 {
            let surface = Surface::new_bgra(size)?;
            surface.write_bgra(&test_pattern(size, phase))?;
            pool.push(surface);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let worst_late_micros = Arc::new(AtomicU64::new(0));
        let worst_late = worst_late_micros.clone();
        let interval = Duration::from_secs(1) / frames_per_second;
        let thread = std::thread::Builder::new()
            .name("ulo-synthetic-source".to_owned())
            .spawn(move || {
                crate::activity::mark_thread_user_interactive();
                let mut next = Instant::now();
                let mut sequence = 0u64;
                while !stop_flag.load(Ordering::Acquire) {
                    let surface = pool[(sequence % POOL_SIZE as u64) as usize].clone();
                    sink(Frame::new(surface, host_time_now(), sequence));
                    sequence += 1;
                    // Keep to an absolute schedule so small timing errors do
                    // not add up. After a long stall, start a new schedule
                    // instead of sending the missed frames in a burst: a
                    // display would not do that either.
                    next += interval;
                    let now = Instant::now();
                    if next < now {
                        next = now + interval;
                    }
                    std::thread::sleep(next - now);
                    let late = Instant::now().saturating_duration_since(next);
                    worst_late.fetch_max(late.as_micros() as u64, Ordering::Relaxed);
                }
            })
            .map_err(|_| MacError::Capture("could not start the source thread".to_owned()))?;
        Ok(Self {
            worst_late_micros,
            stop,
            thread: Some(thread),
        })
    }

    /// The longest the pacing timer has overslept so far. Tells a slow
    /// machine (late timers) apart from a slow pipeline (slow sink).
    pub fn worst_timer_lateness(&self) -> Duration {
        Duration::from_micros(self.worst_late_micros.load(Ordering::Relaxed))
    }

    /// Stops the source and waits until its thread has finished, so no frame
    /// is delivered after this returns.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            // A panic in the sink already printed its message; nothing to add.
            let _ = thread.join();
        }
    }
}

impl Drop for SyntheticSource {
    fn drop(&mut self) {
        self.stop();
    }
}
