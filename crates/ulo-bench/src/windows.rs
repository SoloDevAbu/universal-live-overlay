//! Windows scenarios, run on top of `ulo-platform-windows`.
//!
//! Every scenario shows real overlay windows and presents through the same
//! code as the app. On a hosted runner the adapter is WARP, the software
//! renderer, so drawing cost shows up as CPU time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ulo_bench::metrics::{
    CPU_PERCENT, DROPPED_PERCENT, FPS, FRAME_INTERVAL_P95_MS, GPU_MEMORY_MB, LATENCY_P50_MS,
    LATENCY_P95_MS, MEMORY_GROWTH_MB, MEMORY_MB,
};
use ulo_bench::report::{Report, ScenarioResult, SourceKind};
use ulo_bench::stats::{Samples, bytes_to_mb};
use ulo_platform_windows::diagnostics::AnimatedWindow;
use ulo_platform_windows::metrics::ProcessSnapshot;
use ulo_platform_windows::{
    AdapterKind, AdapterPreference, CaptureOptions, CaptureTarget, FrameSource, GpuDevice, Overlay,
    OverlayConfig, PixelSize, PlatformError, QpcTime, SyntheticPattern, SyntheticSource,
    WgcSession, WindowRect, is_capture_supported,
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

/// A real capture: a second thread shows an ordinary 720p window whose content
/// changes 60 times per second, Windows Graphics Capture captures that window, and an
/// overlay shows the captured frames. CPU and memory include the thread that
/// animates the captured window.
fn window_capture(gpu: &GpuDevice) -> Result<ScenarioResult, String> {
    if !is_capture_supported() {
        return Err("Windows Graphics Capture is not supported on this machine".to_owned());
    }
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

    let result = (|| {
        let handle = handle_receiver
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "the captured window did not appear".to_owned())??;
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
    })();

    stop.store(true, Ordering::Release);
    let _ = animator.join();
    result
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
