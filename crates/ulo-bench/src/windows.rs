//! Windows scenarios, run on top of `ulo-platform-windows`.
//!
//! Every scenario shows real overlay windows and presents through the same
//! code as the app. On a hosted runner the adapter is WARP, the software
//! renderer, so drawing cost shows up as CPU time.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ulo_core::engine::{
    BackendEvent, CaptureTarget as SourceTarget, CreateOverlay, Engine, EngineSettings, EventSink,
};
use ulo_core::{Rect, RefreshRate, Size};

use ulo_bench::metrics::{
    CPU_PERCENT, DROPPED_PERCENT, FPS, FRAME_INTERVAL_P95_MS, GPU_MEMORY_MB, LATENCY_P50_MS,
    LATENCY_P95_MS, MEMORY_GROWTH_MB, MEMORY_MB,
};
use ulo_bench::report::{Report, ScenarioResult, SourceKind};
use ulo_bench::soak::{self, Gauge, Held, Outcome, Plan, Stage};
use ulo_bench::stats::{Samples, bytes_to_mb};
use ulo_platform_windows::diagnostics::AnimatedWindow;
use ulo_platform_windows::metrics::ProcessSnapshot;
use ulo_platform_windows::{
    AdapterKind, AdapterPreference, CaptureOptions, CaptureTarget, FrameSource, GpuDevice, Overlay,
    OverlayConfig, PixelSize, PlatformError, QpcTime, SyntheticPattern, SyntheticSource,
    WgcSession, WindowRect, WindowsBackend, is_capture_supported,
};

pub const PLATFORM: &str = "windows-x64";

const TARGET_FPS: u32 = 60;
/// Not measured: the first frames pay for one-time setup.
const WARM_UP: Duration = Duration::from_millis(500);
const MEASURE: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(2);
const LIFECYCLE_CYCLES: u32 = 50;
const OVERLAY_RECT: WindowRect = WindowRect {
    x: 40,
    y: 40,
    width: 640,
    height: 360,
};
const FULL_HD: PixelSize = PixelSize::new(1920, 1080);
const HD: PixelSize = PixelSize::new(1280, 720);

pub fn run() -> Result<Report, String> {
    let gpu = GpuDevice::new(AdapterPreference::Auto).map_err(describe)?;
    let kind = match gpu.kind() {
        AdapterKind::Hardware => "hardware",
        AdapterKind::Software => "software",
    };
    let renderer = format!("Direct3D 11, {} ({kind})", gpu.adapter_name());
    let mut report = Report::new(PLATFORM, renderer);

    report.scenarios.push(idle(&gpu)?);
    report.scenarios.push(synthetic(&gpu)?);
    match window_capture(&gpu) {
        Ok(scenario) => report.scenarios.push(scenario),
        Err(reason) => report
            .notes
            .push(format!("window capture was not measured: {reason}")),
    }
    report.scenarios.push(lifecycle(&gpu)?);
    // The whole engine, as the app runs it, on its own device and thread.
    drop(gpu);
    for overlays in ENGINE_OVERLAY_COUNTS {
        match engine_overlays(overlays) {
            Ok(scenario) => report.scenarios.push(scenario),
            Err(reason) => report.notes.push(format!(
                "the engine with {overlays} overlays was not measured: {reason}"
            )),
        }
    }
    Ok(report)
}

fn describe(error: PlatformError) -> String {
    error.to_string()
}

fn snapshot() -> Result<ProcessSnapshot, String> {
    ProcessSnapshot::take().map_err(describe)
}

/// The device exists but nothing is captured or shown. This is the app
/// sitting in the tray, and must cost next to nothing.
fn idle(gpu: &GpuDevice) -> Result<ScenarioResult, String> {
    let before = snapshot()?;
    std::thread::sleep(IDLE);
    let after = snapshot()?;

    let mut scenario = ScenarioResult::new("idle", SourceKind::None);
    scenario.duration_ms = IDLE.as_millis() as u64;
    scenario.set(&CPU_PERCENT, after.cpu_percent_since(&before));
    scenario.set(&MEMORY_MB, bytes_to_mb(after.private_bytes));
    set_gpu_memory(&mut scenario, gpu);
    Ok(scenario)
}

/// Generated 1080p frames at 60 per second, scaled into one overlay.
fn synthetic(gpu: &GpuDevice) -> Result<ScenarioResult, String> {
    let source = SyntheticSource::new(gpu, FULL_HD, TARGET_FPS, SyntheticPattern::MovingBar)
        .map_err(describe)?;
    let mut overlay =
        Overlay::new(gpu, source, OverlayConfig::new(OVERLAY_RECT)).map_err(describe)?;
    let mut scenario = ScenarioResult::new("synthetic_1080p_60", SourceKind::Synthetic);
    scenario.width = FULL_HD.width;
    scenario.height = FULL_HD.height;
    measure(gpu, &mut overlay, &mut scenario, |source| {
        Some(source.frames_generated())
    })?;
    Ok(scenario)
}

/// An ordinary 720p window whose content changes 60 times per second, on a
/// thread of its own. A capture only delivers frames when its source
/// changes, so this is what gives a benchmark of real capture something to
/// measure. Gone when dropped.
struct AnimatedSource {
    handle: isize,
    stop: Arc<AtomicBool>,
    animator: Option<JoinHandle<()>>,
}

impl AnimatedSource {
    fn open() -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (handle_sender, handle_receiver) = mpsc::channel::<Result<isize, String>>();
        let thread_stop = Arc::clone(&stop);
        let animator = std::thread::spawn(move || {
            let run = || -> Result<(), PlatformError> {
                let rect = WindowRect {
                    x: 0,
                    y: 0,
                    width: HD.width,
                    height: HD.height,
                };
                let mut window = AnimatedWindow::show(rect)?;
                let _ = handle_sender.send(Ok(window.raw_handle()));
                window.animate_until(&thread_stop, TARGET_FPS)
            };
            if let Err(error) = run() {
                let _ = handle_sender.send(Err(error.to_string()));
            }
        });
        let mut source = Self {
            handle: 0,
            stop,
            animator: Some(animator),
        };
        source.handle = handle_receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "the captured window did not appear".to_owned())
            .and_then(|handle| handle)?;
        Ok(source)
    }
}

impl Drop for AnimatedSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(animator) = self.animator.take() {
            let _ = animator.join();
        }
    }
}

/// Runs `measure` with the handle of an [`AnimatedSource`].
fn with_animated_window<T>(measure: impl FnOnce(isize) -> Result<T, String>) -> Result<T, String> {
    let source = AnimatedSource::open()?;
    measure(source.handle)
}

/// Two windows and the main monitor, on the real capture path.
struct WindowsStage {
    windows: Vec<AnimatedSource>,
    events: Receiver<BackendEvent>,
}

pub fn soak(time: Duration) -> Result<Outcome, String> {
    if !is_capture_supported() {
        return Err("Windows Graphics Capture is not supported on this machine".to_owned());
    }
    let (sender, events) = mpsc::channel();
    let backend = WindowsBackend::new(EventSink::new(move |event| {
        let _ = sender.send(event);
    }));
    let mut engine = Engine::new(backend, EngineSettings::default());
    let mut stage = WindowsStage {
        windows: Vec::new(),
        events,
    };
    soak::run(&mut stage, &mut engine, &Plan::lasting(time))
}

impl Stage for WindowsStage {
    type Backend = WindowsBackend;

    fn open_sources(
        &mut self,
        engine: &mut Engine<WindowsBackend>,
    ) -> Result<Vec<(SourceTarget, Size)>, String> {
        let mut sources = Vec::new();
        for _ in 0..2 {
            let window = AnimatedSource::open()?;
            let target = SourceTarget::window(window.handle as usize as u64);
            sources.push((target, Size::new(HD.width, HD.height)));
            self.windows.push(window);
        }
        let listed = engine.list_sources().map_err(|error| error.to_string())?;
        sources.extend(listed.monitors.iter().take(1).map(|monitor| {
            let size = Size::new(monitor.bounds.width, monitor.bounds.height);
            (SourceTarget::monitor(monitor.id), size)
        }));
        Ok(sources)
    }

    fn close_sources(&mut self) {
        self.windows.clear();
    }

    // The backend has a thread of its own, so any thread may call it.
    fn call<R: Send>(
        &mut self,
        engine: &mut Engine<WindowsBackend>,
        work: impl FnOnce(&mut Engine<WindowsBackend>) -> R + Send,
    ) -> Result<R, String> {
        Ok(work(engine))
    }

    fn rest(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    fn events(&mut self) -> Vec<BackendEvent> {
        self.events.try_iter().collect()
    }

    fn drawn(&mut self, engine: &Engine<WindowsBackend>) -> usize {
        engine
            .overlays()
            .iter()
            .filter(|overlay| engine.backend().read_back(overlay.id).is_some())
            .count()
    }

    fn held(&mut self, engine: &Engine<WindowsBackend>) -> Held {
        let stats = engine.backend().stats();
        Held {
            sessions: stats.live_sessions,
            surfaces: stats.live_surfaces,
        }
    }

    fn gauges(&mut self, engine: &Engine<WindowsBackend>) -> Result<Vec<Gauge>, String> {
        let process = snapshot()?;
        let stats = engine.backend().stats();
        // Windows keeps one connection to its capture service for every
        // capture ever started (see `tests/cleanup.rs` of the platform crate).
        let kept_by_windows = stats.sessions_started + stats.captures_restarted;
        let handles = i64::from(process.handles) - kept_by_windows as i64;
        let gauge = |name, value, may_grow| Gauge {
            name,
            value,
            may_grow,
        };
        let mut gauges = vec![
            gauge(
                "private memory (MB)",
                bytes_to_mb(process.private_bytes),
                24.0,
            ),
            gauge("handles", handles as f64, 24.0),
            gauge("window objects", f64::from(process.user_objects), 4.0),
            gauge("GDI objects", f64::from(process.gdi_objects), 8.0),
        ];
        // Only with a real graphics card; the software renderer has none.
        if let Some(bytes) = stats.video_memory_bytes {
            gauges.push(gauge("graphics memory (MB)", bytes_to_mb(bytes), 24.0));
        }
        Ok(gauges)
    }
}

/// A real capture: Windows Graphics Capture captures the animated window
/// and an overlay shows the captured frames. CPU and memory include the
/// thread that animates the captured window.
fn window_capture(gpu: &GpuDevice) -> Result<ScenarioResult, String> {
    if !is_capture_supported() {
        return Err("Windows Graphics Capture is not supported on this machine".to_owned());
    }
    with_animated_window(|handle| {
        let session = WgcSession::start(
            gpu,
            CaptureTarget::from_raw_window(handle),
            CaptureOptions::default(),
        )
        .map_err(describe)?;
        let mut overlay =
            Overlay::new(gpu, session, OverlayConfig::new(OVERLAY_RECT)).map_err(describe)?;
        let mut scenario = ScenarioResult::new("window_capture_720p_60", SourceKind::Window);
        scenario.width = HD.width;
        scenario.height = HD.height;
        // The system does not say how many frames a capture skipped.
        measure(gpu, &mut overlay, &mut scenario, |_| None)?;
        if scenario.value(FPS.name).unwrap_or(0.0) < 1.0 {
            return Err("the capture delivered no frames".to_owned());
        }
        Ok(scenario)
    })
}

/// How many overlays the engine scenarios show.
const ENGINE_OVERLAY_COUNTS: [u32; 3] = [1, 4, 8];
/// Size of one overlay in the engine scenarios, and how far apart they are
/// placed. Eight of them fit side by side on the runner's 1024x768 screen,
/// so none is covered and the compositor shows them all.
const ENGINE_OVERLAY: (u32, u32) = (240, 135);
const ENGINE_PITCH: (i32, i32) = (245, 145);
const ENGINE_COLUMNS: u32 = 4;

/// The engine as the app runs it: `count` overlays of the animated window
/// at 60 FPS, every second one showing a cropped part, all on the one
/// capture session the engine shares between them. This is the cost of a
/// user's second, fourth and eighth overlay of a source.
fn engine_overlays(count: u32) -> Result<ScenarioResult, String> {
    if !is_capture_supported() {
        return Err("Windows Graphics Capture is not supported on this machine".to_owned());
    }
    with_animated_window(|handle| {
        // Nothing reported matters here: the source stays, the device stays.
        let backend = WindowsBackend::new(EventSink::discard());
        let mut engine = Engine::new(backend, EngineSettings::default());
        let target = SourceTarget::window(handle as usize as u64);
        for index in 0..count {
            let (column, row) = (index % ENGINE_COLUMNS, index / ENGINE_COLUMNS);
            let mut request = CreateOverlay::of(target);
            request.frame = Some(Rect::new(
                20 + column as i32 * ENGINE_PITCH.0,
                HD.height as i32 / 2 + row as i32 * ENGINE_PITCH.1,
                ENGINE_OVERLAY.0,
                ENGINE_OVERLAY.1,
            ));
            request.refresh_rate = Some(RefreshRate::Fps60);
            if index % 2 == 1 {
                request.crop = Some(Rect::new(
                    (index * 40) as i32,
                    60,
                    HD.width / 2,
                    HD.height / 2,
                ));
            }
            engine
                .create_overlay(&request)
                .map_err(|error| error.to_string())?;
        }
        let sessions = engine.stats().sessions;
        if sessions != 1 {
            return Err(format!(
                "{count} overlays of one window ran on {sessions} sessions"
            ));
        }

        std::thread::sleep(WARM_UP);
        engine.backend().record_presentations(true);
        let before = snapshot()?;
        std::thread::sleep(MEASURE);
        let after = snapshot()?;
        let presentations = engine.backend().record_presentations(false);
        let elapsed = after.taken_at.duration_since(before.taken_at);

        let mut intervals = Samples::with_capacity(presentations.len());
        let mut latencies = Samples::with_capacity(presentations.len());
        let mut previous: BTreeMap<u32, QpcTime> = BTreeMap::new();
        for presented in &presentations {
            latencies.push(presented.latency());
            if let Some(previous) = previous.insert(presented.overlay.0, presented.presented_at) {
                intervals.push(presented.presented_at.saturating_since(previous));
            }
        }

        let mut scenario = ScenarioResult::new(
            &format!("engine_window_720p_60_x{count}"),
            SourceKind::Window,
        );
        scenario.width = HD.width;
        scenario.height = HD.height;
        scenario.target_fps = TARGET_FPS;
        scenario.overlays = count;
        scenario.duration_ms = elapsed.as_millis() as u64;
        // Per overlay, so the figure can be compared across the three counts.
        let per_overlay = presentations.len() as f64 / f64::from(count);
        scenario.set(&FPS, per_overlay / elapsed.as_secs_f64());
        if scenario.value(FPS.name).unwrap_or(0.0) < 1.0 {
            return Err("the overlays presented no frames".to_owned());
        }
        if let Some(value) = intervals.percentile_ms(95.0) {
            scenario.set(&FRAME_INTERVAL_P95_MS, value);
        }
        if let Some(value) = latencies.percentile_ms(50.0) {
            scenario.set(&LATENCY_P50_MS, value);
        }
        if let Some(value) = latencies.percentile_ms(95.0) {
            scenario.set(&LATENCY_P95_MS, value);
        }
        scenario.set(&CPU_PERCENT, after.cpu_percent_since(&before));
        scenario.set(&MEMORY_MB, bytes_to_mb(after.private_bytes));
        Ok(scenario)
    })
}

/// Overlays are created and destroyed in a loop. Memory must not grow.
fn lifecycle(gpu: &GpuDevice) -> Result<ScenarioResult, String> {
    let cycle = || -> Result<(), PlatformError> {
        let source = SyntheticSource::new(gpu, HD, TARGET_FPS, SyntheticPattern::MovingBar)?;
        let mut overlay = Overlay::new(gpu, source, OverlayConfig::new(OVERLAY_RECT))?;
        for _ in 0..3 {
            overlay.render_next()?;
        }
        Ok(())
    };
    for _ in 0..5 {
        cycle().map_err(describe)?;
    }
    let started = Instant::now();
    let before = snapshot()?;
    let gpu_before = gpu.video_memory_bytes();
    for _ in 0..LIFECYCLE_CYCLES {
        cycle().map_err(describe)?;
    }
    let after = snapshot()?;

    let mut scenario = ScenarioResult::new("overlay_lifecycle", SourceKind::Synthetic);
    scenario.width = HD.width;
    scenario.height = HD.height;
    scenario.overlays = LIFECYCLE_CYCLES;
    scenario.duration_ms = started.elapsed().as_millis() as u64;
    let growth = after.private_bytes.saturating_sub(before.private_bytes);
    scenario.set(&MEMORY_GROWTH_MB, bytes_to_mb(growth));
    if let (Some(before), Some(after)) = (gpu_before, gpu.video_memory_bytes()) {
        scenario.set(
            &ulo_bench::metrics::GPU_MEMORY_GROWTH_MB,
            bytes_to_mb(after.saturating_sub(before)),
        );
    }
    Ok(scenario)
}

/// Runs `overlay` for the warm-up and the measured time and records frame
/// rate, pacing, latency, CPU and memory. `frames_produced` reads how many
/// frames the source has made so far, where the source knows.
fn measure<S: FrameSource>(
    gpu: &GpuDevice,
    overlay: &mut Overlay<'_, S>,
    scenario: &mut ScenarioResult,
    frames_produced: impl Fn(&S) -> Option<u64>,
) -> Result<(), String> {
    overlay.run_for(WARM_UP, |_| {}).map_err(describe)?;
    let produced_before = frames_produced(overlay.source());

    let mut intervals = Samples::with_capacity(512);
    let mut latencies = Samples::with_capacity(512);
    let mut previous: Option<QpcTime> = None;
    let mut frames = 0u32;
    let before = snapshot()?;
    overlay
        .run_for(MEASURE, |presented| {
            frames += 1;
            latencies.push(presented.latency());
            if let Some(previous) = previous {
                intervals.push(presented.presented_at.saturating_since(previous));
            }
            previous = Some(presented.presented_at);
        })
        .map_err(describe)?;
    let after = snapshot()?;
    let elapsed = after.taken_at.duration_since(before.taken_at);

    scenario.target_fps = TARGET_FPS;
    scenario.overlays = 1;
    scenario.duration_ms = elapsed.as_millis() as u64;
    scenario.set(&FPS, f64::from(frames) / elapsed.as_secs_f64());
    if let Some(value) = intervals.percentile_ms(95.0) {
        scenario.set(&FRAME_INTERVAL_P95_MS, value);
    }
    if let Some(value) = latencies.percentile_ms(50.0) {
        scenario.set(&LATENCY_P50_MS, value);
    }
    if let Some(value) = latencies.percentile_ms(95.0) {
        scenario.set(&LATENCY_P95_MS, value);
    }
    if let (Some(before), Some(after)) = (produced_before, frames_produced(overlay.source())) {
        let produced = after.saturating_sub(before).max(1) as f64;
        let dropped = (produced - f64::from(frames)).max(0.0);
        scenario.set(&DROPPED_PERCENT, dropped / produced * 100.0);
    }
    scenario.set(&CPU_PERCENT, after.cpu_percent_since(&before));
    scenario.set(&MEMORY_MB, bytes_to_mb(after.private_bytes));
    set_gpu_memory(scenario, gpu);
    Ok(())
}

/// The software renderer reports no video memory, so the metric is left out there.
fn set_gpu_memory(scenario: &mut ScenarioResult, gpu: &GpuDevice) {
    if let Some(bytes) = gpu.video_memory_bytes() {
        scenario.set(&GPU_MEMORY_MB, bytes_to_mb(bytes));
    }
}
