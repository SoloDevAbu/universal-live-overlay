//! macOS scenarios: the real Metal and window-server path, fed by generated
//! frames, plus real display capture where the machine permits it.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use ulo_bench::metrics::{
    CPU_PERCENT, DROPPED_PERCENT, FPS, FRAME_INTERVAL_P95_MS, GPU_MEMORY_GROWTH_MB, GPU_MEMORY_MB,
    LATENCY_P50_MS, LATENCY_P95_MS, MEMORY_GROWTH_MB, MEMORY_MB,
};
use ulo_bench::process::ProcessSample;
use ulo_bench::report::{Report, ScenarioResult, SourceKind};
use ulo_bench::soak::{self, Gauge, Held, Outcome, Plan, Stage};
use ulo_bench::stats::{Samples, bytes_to_mb};
use ulo_core::engine::{
    BackendEvent, CaptureTarget as EngineTarget, CreateOverlay, Engine, EngineSettings, EventSink,
    OverlayId,
};
use ulo_core::{Rect, RefreshRate, Size};
use ulo_platform_macos::capture::{
    self, CaptureConfig, CaptureSession, CaptureTarget, ShareableContent,
};
use ulo_platform_macos::synthetic::SyntheticSource;
use ulo_platform_macos::{
    GpuContext, LiveActivity, MacBackend, MacBackendOptions, MainThreadMarker, OverlayOptions,
    OverlayPanel, OverlayPresenter, PresenterStats, StatsSnapshot, standalone,
};

pub const PLATFORM: &str = "macos-arm64";

/// Time for windows to appear and pools to fill before measuring starts.
const WARM_UP: Duration = Duration::from_millis(700);

struct Bench {
    mtm: MainThreadMarker,
    gpu: Arc<GpuContext>,
}

pub fn run() -> Result<Report, String> {
    standalone::with_autorelease_pool(run_scenarios)
}

fn run_scenarios() -> Result<Report, String> {
    let mtm = standalone::init().ok_or("the benchmark must start on the main thread")?;
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let bench = Bench { mtm, gpu };
    let mut report = Report::new(PLATFORM, bench.gpu.device_name());
    report.notes.push(
        "Hosted runners have a virtual display and a paravirtual GPU. These numbers catch \
         regressions; they are not what a real Mac achieves."
            .to_owned(),
    );

    report.scenarios.push(bench.idle()?);
    // From here on overlays are live, and the process says so to the system,
    // as the application will. The idle scenario above runs without it.
    let _activity = LiveActivity::begin();
    for (name, size, fps, overlays, seconds) in [
        ("synthetic_1080p_60", Size::new(1920, 1080), 60, 1, 5),
        ("synthetic_1080p_30", Size::new(1920, 1080), 30, 1, 3),
        ("synthetic_1080p_15", Size::new(1920, 1080), 15, 1, 3),
        ("synthetic_720p_30_x4", Size::new(1280, 720), 30, 4, 3),
    ] {
        let (scenario, note) =
            bench.synthetic(name, size, fps, overlays, Duration::from_secs(seconds))?;
        report.scenarios.push(scenario);
        report.notes.extend(note);
    }
    report.scenarios.push(bench.frozen_overlay()?);
    report.scenarios.push(bench.session_churn()?);
    // The same path as the application takes: the capture engine on the
    // macOS backend, one shared capture, 1, 4 and 8 overlays.
    for (name, overlays) in [
        ("engine_720p_30_x1", 1),
        ("engine_720p_30_x4", 4),
        ("engine_720p_30_x8", 8),
    ] {
        let (scenario, note) = bench.engine_overlays(name, overlays, Duration::from_secs(3))?;
        report.scenarios.push(scenario);
        report.notes.extend(note);
    }
    let (scenario, note) = bench.engine_churn()?;
    report.scenarios.push(scenario);
    report.notes.push(note);

    if capture::has_permission() {
        let (scenario, note) = bench.display_capture(Duration::from_secs(5))?;
        report.scenarios.push(scenario);
        report.notes.extend(note);
    } else {
        report.notes.push(
            "Screen Recording permission is not granted on this machine, so real \
             ScreenCaptureKit capture was not measured. Only generated frames were used."
                .to_owned(),
        );
    }
    Ok(report)
}

/// Every monitor of the machine, fed with generated frames: a hosted Mac's
/// screen stands still.
struct MacStage {
    bench: Bench,
    events: Receiver<BackendEvent>,
}

const SOAK_SOURCE: Size = Size::new(1280, 720);

pub fn soak(time: Duration) -> Result<Outcome, String> {
    standalone::with_autorelease_pool(|| {
        let mtm = standalone::init().ok_or("the soak test must start on the main thread")?;
        let gpu = GpuContext::new().map_err(|e| e.to_string())?;
        let (sender, events) = mpsc::channel();
        let backend = MacBackend::with_options(
            EventSink::new(move |event| {
                let _ = sender.send(event);
            }),
            MacBackendOptions {
                synthetic_frames: Some(SOAK_SOURCE),
                ..MacBackendOptions::default()
            },
        );
        let mut engine = Engine::new(backend, EngineSettings::default());
        let mut stage = MacStage {
            bench: Bench { mtm, gpu },
            events,
        };
        // No more at once than the pool of closed overlay windows takes:
        // each one beyond that is destroyed, which costs the memory that is
        // known from docs/PROGRESS.md (Phase 1M).
        let plan = Plan {
            overlays: 8,
            settle: Duration::from_millis(700),
            ..Plan::lasting(time)
        };
        soak::run(&mut stage, &mut engine, &plan)
    })
}

impl Stage for MacStage {
    type Backend = MacBackend;

    fn open_sources(
        &mut self,
        engine: &mut Engine<MacBackend>,
    ) -> Result<Vec<(EngineTarget, Size)>, String> {
        let monitor = self.bench.primary_monitor(engine)?;
        Ok(vec![(monitor, SOAK_SOURCE)])
    }

    fn close_sources(&mut self) {}

    fn call<R: Send>(
        &mut self,
        engine: &mut Engine<MacBackend>,
        work: impl FnOnce(&mut Engine<MacBackend>) -> R + Send,
    ) -> Result<R, String> {
        self.bench.call(engine, work)
    }

    fn rest(&mut self, time: Duration) {
        standalone::pump(self.bench.mtm, time);
    }

    fn events(&mut self) -> Vec<BackendEvent> {
        self.events.try_iter().collect()
    }

    fn drawn(&mut self, engine: &Engine<MacBackend>) -> usize {
        let stats = engine.backend().surface_stats();
        let drew = |stats: &PresenterStats| stats.snapshot().presented > 0;
        stats.iter().filter(|(_, stats)| drew(stats)).count()
    }

    fn held(&mut self, engine: &Engine<MacBackend>) -> Held {
        Held {
            sessions: engine.backend().diagnostics().sessions,
            surfaces: engine.backend().surface_stats().len(),
        }
    }

    fn gauges(&mut self, _engine: &Engine<MacBackend>) -> Result<Vec<Gauge>, String> {
        Ok(vec![
            Gauge {
                name: "memory (MB)",
                value: bytes_to_mb(self.bench.sample()?.memory_bytes),
                may_grow: 32.0,
            },
            Gauge {
                name: "graphics memory (MB)",
                value: bytes_to_mb(self.bench.gpu.allocated_bytes()),
                may_grow: 16.0,
            },
        ])
    }
}

impl Bench {
    fn sample(&self) -> Result<ProcessSample, String> {
        ProcessSample::now().ok_or_else(|| "cannot read process statistics".to_owned())
    }

    fn panels(&self, count: u32) -> Result<Vec<OverlayPanel>, String> {
        let (width, height) = if count == 1 {
            (480.0, 270.0)
        } else {
            (320.0, 180.0)
        };
        let mut panels = Vec::new();
        for index in 0..count {
            let options = OverlayOptions {
                x: 40.0 + f64::from(index % 2) * (width + 20.0),
                y: 40.0 + f64::from(index / 2) * (height + 20.0),
                width,
                height,
                ..OverlayOptions::default()
            };
            let panel = OverlayPanel::new(self.mtm, self.gpu.clone(), &options)
                .map_err(|e| e.to_string())?;
            panel.show();
            panels.push(panel);
        }
        Ok(panels)
    }

    /// The process with AppKit and Metal initialised and nothing to show.
    fn idle(&self) -> Result<ScenarioResult, String> {
        let duration = Duration::from_secs(2);
        standalone::pump(self.mtm, Duration::from_millis(300));
        let before = self.sample()?;
        standalone::pump(self.mtm, duration);
        let after = self.sample()?;
        let mut scenario = ScenarioResult::new("idle", SourceKind::None);
        scenario.duration_ms = duration.as_millis() as u64;
        scenario.set(&CPU_PERCENT, after.cpu_percent_since(&before));
        scenario.set(&MEMORY_MB, bytes_to_mb(after.memory_bytes));
        Ok(scenario)
    }

    /// A visible overlay whose source delivers nothing, like a frozen frame.
    /// It must cost no CPU: nothing is redrawn while nothing changes.
    fn frozen_overlay(&self) -> Result<ScenarioResult, String> {
        let duration = Duration::from_secs(2);
        let panels = self.panels(1)?;
        let mut presenter = panels[0].presenter();
        let mut source = SyntheticSource::start(panels[0].pixel_size(), 30, move |frame| {
            presenter.present(&frame);
        })
        .map_err(|e| e.to_string())?;
        standalone::pump(self.mtm, WARM_UP);
        source.stop();
        standalone::pump(self.mtm, Duration::from_millis(300));

        let before = self.sample()?;
        standalone::pump(self.mtm, duration);
        let after = self.sample()?;
        let mut scenario = ScenarioResult::new("frozen_overlay", SourceKind::None);
        scenario.overlays = 1;
        scenario.duration_ms = duration.as_millis() as u64;
        scenario.set(&CPU_PERCENT, after.cpu_percent_since(&before));
        Ok(scenario)
    }

    fn synthetic(
        &self,
        name: &str,
        size: Size,
        fps: u32,
        overlays: u32,
        duration: Duration,
    ) -> Result<(ScenarioResult, Option<String>), String> {
        let panels = self.panels(overlays)?;
        let mut presenters: Vec<OverlayPresenter> =
            panels.iter().map(OverlayPanel::presenter).collect();
        // One source for all overlays: they share its surfaces.
        let mut source = SyntheticSource::start(size, fps, move |frame| {
            for presenter in &mut presenters {
                presenter.present(&frame);
            }
        })
        .map_err(|e| e.to_string())?;

        let mut scenario = ScenarioResult::new(name, SourceKind::Synthetic);
        (scenario.width, scenario.height) = (size.width, size.height);
        (scenario.target_fps, scenario.overlays) = (fps, overlays);
        let note = self.measure(&mut scenario, &stats_of(&panels), duration)?;
        source.stop();
        Ok((scenario, note))
    }

    /// Real capture of the main display. A generated animation is on screen
    /// during the measurement so the display keeps changing; otherwise
    /// ScreenCaptureKit would rightly deliver almost no frames.
    fn display_capture(
        &self,
        duration: Duration,
    ) -> Result<(ScenarioResult, Option<String>), String> {
        let panels = self.panels(2)?;
        let mut animation = panels[0].presenter();
        let mut animation_source =
            SyntheticSource::start(panels[0].pixel_size(), 60, move |frame| {
                animation.present(&frame);
            })
            .map_err(|e| e.to_string())?;

        let content = ShareableContent::current().map_err(|e| e.to_string())?;
        let display = *content.displays().first().ok_or("no display to capture")?;
        let config = CaptureConfig {
            frame_size: display.size,
            frames_per_second: 60,
            show_cursor: true,
            // The animation overlay is the content being captured.
            exclude_own_windows: false,
        };
        let mut mirror = panels[1].presenter();
        let mut session = CaptureSession::start(
            &content,
            CaptureTarget::Display(display.id),
            &config,
            move |frame| {
                mirror.present(&frame);
            },
        )
        .map_err(|e| e.to_string())?;

        let mut scenario = ScenarioResult::new("display_capture_60", SourceKind::Display);
        (scenario.width, scenario.height) = (display.size.width, display.size.height);
        (scenario.target_fps, scenario.overlays) = (60, 1);
        let note = self.measure(&mut scenario, &stats_of(&panels[1..]), duration)?;
        session.stop().map_err(|e| e.to_string())?;
        animation_source.stop();
        Ok((scenario, note))
    }

    /// Measures the overlays with these statistics for `duration` while
    /// their source runs.
    fn measure(
        &self,
        scenario: &mut ScenarioResult,
        panels: &[Arc<PresenterStats>],
        duration: Duration,
    ) -> Result<Option<String>, String> {
        standalone::pump(self.mtm, WARM_UP);
        for stats in panels {
            stats.reset();
        }
        let before = self.sample()?;
        standalone::pump(self.mtm, duration);
        let after = self.sample()?;
        let snapshots: Vec<StatsSnapshot> = panels.iter().map(|stats| stats.snapshot()).collect();

        let seconds = after.taken_at.duration_since(before.taken_at).as_secs_f64();
        let presented: u64 = snapshots.iter().map(|s| s.presented).sum();
        let received: u64 = snapshots.iter().map(|s| s.received).sum();
        let lost: u64 = snapshots.iter().map(|s| s.dropped + s.failed).sum();
        let mut latency = Samples::default();
        let mut on_screen = Samples::default();
        let mut intervals = Samples::default();
        for snapshot in &snapshots {
            for value in &snapshot.gpu_latency {
                latency.push_millis(value * 1000.0);
            }
            for value in &snapshot.present_latency {
                on_screen.push_millis(value * 1000.0);
            }
            for pair in snapshot.completed_at.windows(2) {
                intervals.push_millis((pair[1] - pair[0]) * 1000.0);
            }
        }
        let (Some(interval_p95), Some(latency_p50), Some(latency_p95)) = (
            intervals.percentile_ms(95.0),
            latency.percentile_ms(50.0),
            latency.percentile_ms(95.0),
        ) else {
            return Err(format!(
                "{}: fewer than two frames were presented ({received} received)",
                scenario.name
            ));
        };

        scenario.duration_ms = (seconds * 1000.0).round() as u64;
        scenario.set(
            &FPS,
            presented as f64 / panels.len().max(1) as f64 / seconds,
        );
        scenario.set(&FRAME_INTERVAL_P95_MS, interval_p95);
        scenario.set(&LATENCY_P50_MS, latency_p50);
        scenario.set(&LATENCY_P95_MS, latency_p95);
        scenario.set(
            &DROPPED_PERCENT,
            lost as f64 * 100.0 / received.max(1) as f64,
        );
        scenario.set(&CPU_PERCENT, after.cpu_percent_since(&before));
        scenario.set(&MEMORY_MB, bytes_to_mb(after.memory_bytes));
        scenario.set(&GPU_MEMORY_MB, bytes_to_mb(self.gpu.allocated_bytes()));

        // Whether the system reports on-screen times varies between machines,
        // so this is information for the reader, not a checked metric.
        Ok(on_screen.percentile_ms(50.0).map(|p50| {
            format!(
                "{}: capture to on-screen time, median {p50:.1} ms over {} frames",
                scenario.name,
                on_screen.len()
            )
        }))
    }

    /// An engine on the macOS backend, fed with generated frames, which a
    /// hosted machine can produce without a changing screen.
    fn engine(&self, source: Size) -> Engine<MacBackend> {
        let backend = MacBackend::with_options(
            EventSink::discard(),
            MacBackendOptions {
                synthetic_frames: Some(source),
                ..MacBackendOptions::default()
            },
        );
        Engine::new(
            backend,
            EngineSettings {
                default_refresh_rate: RefreshRate::Fps30,
                default_opacity_percent: 100,
                adaptive_refresh: true,
                resolution_scale_percent: 100,
                exclude_overlays_from_capture: false,
                snap_distance: Some(12),
            },
        )
    }

    /// Calls the engine from a worker thread while this thread serves
    /// AppKit, which is how the application calls it.
    fn call<R: Send>(
        &self,
        engine: &mut Engine<MacBackend>,
        work: impl FnOnce(&mut Engine<MacBackend>) -> R + Send,
    ) -> Result<R, String> {
        let mtm = self.mtm;
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || work(engine));
            while !worker.is_finished() {
                standalone::pump(mtm, Duration::from_millis(2));
            }
            worker
                .join()
                .map_err(|_| "an engine call panicked".to_owned())
        })
    }

    fn primary_monitor(&self, engine: &mut Engine<MacBackend>) -> Result<EngineTarget, String> {
        let sources = self
            .call(engine, |engine| engine.list_sources())?
            .map_err(|e| e.to_string())?;
        sources
            .monitors
            .iter()
            .find(|monitor| monitor.primary)
            .map(|monitor| EngineTarget::monitor(monitor.id))
            .ok_or_else(|| "no monitor to place overlays on".to_owned())
    }

    fn create_overlay(
        &self,
        engine: &mut Engine<MacBackend>,
        target: EngineTarget,
        frame: Rect,
    ) -> Result<OverlayId, String> {
        let request = CreateOverlay {
            frame: Some(frame),
            refresh_rate: Some(RefreshRate::Fps30),
            ..CreateOverlay::of(target)
        };
        self.call(engine, |engine| engine.create_overlay(&request))?
            .map(|overlay| overlay.id)
            .map_err(|e| e.to_string())
    }

    /// `overlays` overlays of one 720p source at 30 FPS, created through the
    /// engine: one capture session, each overlay paced on its own.
    fn engine_overlays(
        &self,
        name: &str,
        overlays: u32,
        duration: Duration,
    ) -> Result<(ScenarioResult, Option<String>), String> {
        let source = Size::new(1280, 720);
        let mut engine = self.engine(source);
        let target = self.primary_monitor(&mut engine)?;
        for index in 0..overlays {
            let frame = Rect::new(
                40 + (index as i32 % 4) * 340,
                80 + (index as i32 / 4) * 200,
                320,
                180,
            );
            self.create_overlay(&mut engine, target, frame)?;
        }
        if engine.stats().sessions != 1 {
            return Err(format!(
                "{name}: {} capture sessions for one source",
                engine.stats().sessions
            ));
        }
        let stats: Vec<Arc<PresenterStats>> = engine
            .backend()
            .surface_stats()
            .into_iter()
            .map(|(_, stats)| stats)
            .collect();

        let mut scenario = ScenarioResult::new(name, SourceKind::Synthetic);
        (scenario.width, scenario.height) = (source.width, source.height);
        (scenario.target_fps, scenario.overlays) = (30, overlays);
        let note = self.measure(&mut scenario, &stats, duration)?;
        self.call(&mut engine, |engine| engine.close_all())?;
        Ok((scenario, note))
    }

    /// Opens and closes 100 overlays through the engine and reports what
    /// memory is left behind. The backend reuses closed overlay windows, so
    /// unlike `session_churn_100`, which destroys every window, this must
    /// not grow: it is the measure of whether pooling contains the leak of
    /// docs/PROGRESS.md (Phase 1M). Sizes alternate, so a reused window
    /// also changes its drawable size every time.
    fn engine_churn(&self) -> Result<(ScenarioResult, String), String> {
        const OVERLAYS: u32 = 100;
        let mut engine = self.engine(Size::new(320, 180));
        let target = self.primary_monitor(&mut engine)?;
        let mut round = 0u32;
        let mut cycle = |engine: &mut Engine<MacBackend>| -> Result<(), String> {
            round += 1;
            let (width, height) = if round.is_multiple_of(2) {
                (480, 270)
            } else {
                (320, 180)
            };
            let id = self.create_overlay(engine, target, Rect::new(40, 80, width, height))?;
            standalone::pump(self.mtm, Duration::from_millis(30));
            self.call(engine, |engine| engine.close_overlay(id))?
                .map_err(|e| e.to_string())?;
            standalone::pump(self.mtm, Duration::from_millis(5));
            Ok(())
        };
        let settle = || -> Result<(f64, f64), String> {
            let mut lowest = f64::MAX;
            for _ in 0..12 {
                standalone::pump(self.mtm, Duration::from_millis(500));
                lowest = lowest.min(bytes_to_mb(self.sample()?.memory_bytes));
            }
            Ok((lowest, bytes_to_mb(self.gpu.allocated_bytes())))
        };
        for _ in 0..40 {
            cycle(&mut engine)?;
        }
        let (memory_before, gpu_before) = settle()?;
        let started = std::time::Instant::now();
        for _ in 0..OVERLAYS {
            cycle(&mut engine)?;
        }
        let elapsed = started.elapsed();
        let (memory_after, gpu_after) = settle()?;
        let diagnostics = engine.backend().diagnostics();

        let mut scenario = ScenarioResult::new("engine_churn_100", SourceKind::Synthetic);
        (scenario.width, scenario.height) = (320, 180);
        scenario.overlays = OVERLAYS;
        scenario.duration_ms = elapsed.as_millis() as u64;
        scenario.set(&MEMORY_GROWTH_MB, memory_after - memory_before);
        scenario.set(&GPU_MEMORY_GROWTH_MB, gpu_after - gpu_before);
        let note = format!(
            "engine_churn_100: {} overlay windows created, {} reused from the pool, {} destroyed",
            diagnostics.panels_created, diagnostics.panels_reused, diagnostics.panels_destroyed
        );
        Ok((scenario, note))
    }

    /// Creates and destroys 100 overlay sessions and reports what memory is
    /// left behind. A leak of any session resource shows up as growth.
    fn session_churn(&self) -> Result<ScenarioResult, String> {
        const SESSIONS: u32 = 100;
        let cycle = || -> Result<(), String> {
            standalone::with_autorelease_pool(|| -> Result<(), String> {
                let panels = self.panels(1)?;
                let mut presenter = panels[0].presenter();
                let mut source = SyntheticSource::start(Size::new(320, 180), 240, move |frame| {
                    presenter.present(&frame);
                })
                .map_err(|e| e.to_string())?;
                standalone::pump(self.mtm, Duration::from_millis(30));
                source.stop();
                Ok(())
            })?;
            standalone::pump(self.mtm, Duration::from_millis(5));
            Ok(())
        };
        // Memory is read as the lowest value seen over six seconds, because
        // the system gives some of it back late. What remains is a known
        // leak of about one overlay-sized buffer per session, see
        // docs/PROGRESS.md (Phase 1M).
        let settle = || -> Result<(f64, f64), String> {
            let mut lowest = f64::MAX;
            for _ in 0..12 {
                standalone::pump(self.mtm, Duration::from_millis(500));
                lowest = lowest.min(bytes_to_mb(self.sample()?.memory_bytes));
            }
            Ok((lowest, bytes_to_mb(self.gpu.allocated_bytes())))
        };
        for _ in 0..40 {
            cycle()?;
        }
        let (memory_before, gpu_before) = settle()?;
        let started = std::time::Instant::now();
        for _ in 0..SESSIONS {
            cycle()?;
        }
        let elapsed = started.elapsed();
        let (memory_after, gpu_after) = settle()?;

        let mut scenario = ScenarioResult::new("session_churn_100", SourceKind::Synthetic);
        (scenario.width, scenario.height) = (320, 180);
        scenario.overlays = SESSIONS;
        scenario.duration_ms = elapsed.as_millis() as u64;
        scenario.set(&MEMORY_GROWTH_MB, memory_after - memory_before);
        scenario.set(&GPU_MEMORY_GROWTH_MB, gpu_after - gpu_before);
        Ok(scenario)
    }
}

fn stats_of(panels: &[OverlayPanel]) -> Vec<Arc<PresenterStats>> {
    panels.iter().map(|panel| panel.stats().clone()).collect()
}
