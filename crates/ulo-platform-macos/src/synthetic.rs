//! A frame source that needs no permission and no display content.
//!
//! It produces IOSurface-backed frames exactly like ScreenCaptureKit does, so
//! everything after the source (texture wrapping, drawing, presenting) is the
//! real path. Used by tests and benchmarks on machines where screen capture
//! is not possible, such as hosted CI runners.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{
    _dispatch_source_type_timer, DispatchObject, DispatchQoS, DispatchQueue, DispatchQueueAttr,
    DispatchRetained, DispatchSource, DispatchTime, GlobalQueueIdentifier,
    dispatch_source_timer_flags_t,
};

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

/// Generates frames at a fixed rate until stopped or dropped.
///
/// Frames are paced by a strict dispatch timer and delivered on a private
/// serial queue at the user-interactive class, the same way ScreenCaptureKit
/// delivers samples. A sleeping thread is not precise enough: on a busy
/// virtual machine a 16 ms sleep was measured to take up to 80 ms.
pub struct SyntheticSource {
    timer: DispatchRetained<DispatchSource>,
    queue: DispatchRetained<DispatchQueue>,
    state: Arc<Mutex<Option<State>>>,
    worst_late_micros: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    stopped: bool,
}

struct State {
    pool: Vec<Surface>,
    sink: Box<dyn FnMut(Frame) + Send>,
    sequence: u64,
    /// When the last delivered frame's handler started and ended.
    last_fired: Option<(Instant, Instant)>,
}

impl std::fmt::Debug for SyntheticSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyntheticSource")
            .field("stopped", &self.stopped)
            .finish_non_exhaustive()
    }
}

impl SyntheticSource {
    /// Starts delivering frames of `size` to `sink`, `frames_per_second`
    /// times a second. The sink runs on the source's queue, like a
    /// ScreenCaptureKit sample handler.
    pub fn start(
        size: Size,
        frames_per_second: u32,
        sink: impl FnMut(Frame) + Send + 'static,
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
        let interval = Duration::from_secs(1) / frames_per_second;
        let state = Arc::new(Mutex::new(Some(State {
            pool,
            sink: Box::new(sink),
            sequence: 0,
            last_fired: None,
        })));
        let worst_late_micros = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));

        let interactive = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        let queue = DispatchQueue::new_with_target(
            "app.ulo.synthetic-source",
            DispatchQueueAttr::SERIAL,
            Some(&interactive),
        );
        // SAFETY: the timer source type takes no handle, and its mask is a
        // set of timer flags. "Strict" asks the system not to delay the
        // timer to save energy.
        let timer = unsafe {
            DispatchSource::new(
                (&raw const _dispatch_source_type_timer).cast_mut(),
                0,
                dispatch_source_timer_flags_t::DISPATCH_TIMER_STRICT.0 as usize,
                Some(&queue),
            )
        };
        let (handler_state, worst_late) = (state.clone(), worst_late_micros.clone());
        let handler_failed = failed.clone();
        let handler = RcBlock::new(move || {
            let mut guard = handler_state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(state) = guard.as_mut() else {
                return;
            };
            let now = Instant::now();
            if let Some((last_start, last_end)) = state.last_fired {
                // A repeating timer keeps its schedule, so after a stall the
                // next fire can follow at once. Skip it: frames closer than
                // half an interval are not what a real source delivers.
                if now.duration_since(last_start) < interval / 2 {
                    return;
                }
                // Late against the moment this fire could first have run: a
                // slow sink must not show up as a late timer.
                let due = (last_start + interval).max(last_end);
                let late = now.saturating_duration_since(due);
                worst_late.fetch_max(late.as_micros() as u64, Ordering::Relaxed);
            }
            let surface = state.pool[(state.sequence % POOL_SIZE as u64) as usize].clone();
            let frame = Frame::new(surface, host_time_now(), state.sequence);
            state.sequence += 1;
            // A panic must not unwind into libdispatch, which would abort the
            // process. End the source instead and let the owner find out.
            let delivered = catch_unwind(AssertUnwindSafe(|| (state.sink)(frame)));
            state.last_fired = Some((now, Instant::now()));
            if delivered.is_err() {
                handler_failed.store(true, Ordering::Release);
                *guard = None;
            }
        });
        // SAFETY: libdispatch copies the block, which captures only data
        // that may be used from the source's queue.
        unsafe { timer.set_event_handler_with_block(RcBlock::as_ptr(&handler)) };
        timer.set_timer(DispatchTime::NOW, interval.as_nanos() as u64, 0);
        timer.activate();

        Ok(Self {
            timer,
            queue,
            state,
            worst_late_micros,
            failed,
            stopped: false,
        })
    }

    /// The longest a frame has been late so far. Tells a slow machine (late
    /// timers) apart from a slow pipeline (slow sink).
    pub fn worst_timer_lateness(&self) -> Duration {
        Duration::from_micros(self.worst_late_micros.load(Ordering::Relaxed))
    }

    /// True once the sink has panicked. The source delivers nothing after that.
    pub fn sink_panicked(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Stops the source. When this returns no frame is being delivered, none
    /// will be, and the sink has been dropped.
    pub fn stop(&mut self) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        self.timer.cancel();
        // Wait for a handler that is running right now.
        self.queue.exec_sync(|| {});
        // Drop the sink here rather than whenever libdispatch releases the
        // handler: the sink usually owns a presenter, which must be gone
        // before its overlay closes.
        let state = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(state);
    }
}

impl Drop for SyntheticSource {
    fn drop(&mut self) {
        self.stop();
    }
}
