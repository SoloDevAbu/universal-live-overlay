//! Shows a live overlay for a few seconds and prints what it measured.
//!
//! ```text
//! cargo run -p ulo-platform-windows --example live_overlay -- [monitor|synthetic] [seconds]
//! ```
//!
//! `monitor` mirrors the primary monitor, `synthetic` shows generated frames.
//! The window can be dragged with the mouse.

#[cfg(not(windows))]
fn main() {
    eprintln!("this example only runs on Windows");
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{Duration, Instant};

    use ulo_platform_windows::capture::primary_monitor;
    use ulo_platform_windows::{
        AdapterPreference, CaptureOptions, CaptureTarget, FrameSource, GpuDevice, Overlay,
        OverlayConfig, PixelSize, PresentedFrame, SyntheticPattern, SyntheticSource, WgcSession,
        WindowRect,
    };

    fn show<S: FrameSource>(
        gpu: &GpuDevice,
        source: S,
        duration: Duration,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rect = WindowRect {
            x: 100,
            y: 100,
            width: 640,
            height: 360,
        };
        let mut overlay = Overlay::new(gpu, source, OverlayConfig::new(rect))?;
        let mut frames = 0u32;
        let mut latency = Duration::ZERO;
        let started = Instant::now();
        overlay.run_for(duration, |presented: &PresentedFrame| {
            frames += 1;
            latency += presented.latency();
        })?;
        let seconds = started.elapsed().as_secs_f64();
        println!(
            "{frames} frames in {seconds:.1} s ({:.1} per second), mean latency {:.2} ms, {:?} adapter",
            f64::from(frames) / seconds,
            latency.as_secs_f64() * 1000.0 / f64::from(frames.max(1)),
            gpu.kind(),
        );
        Ok(())
    }

    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "monitor".to_owned());
    let seconds: u64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(10);
    let duration = Duration::from_secs(seconds);

    let gpu = GpuDevice::new(AdapterPreference::Auto)?;
    match mode.as_str() {
        "synthetic" => {
            let source = SyntheticSource::new(
                &gpu,
                PixelSize::new(1920, 1080),
                60,
                SyntheticPattern::MovingBar,
            )?;
            show(&gpu, source, duration)
        }
        "monitor" => {
            let source = WgcSession::start(
                &gpu,
                CaptureTarget::Monitor(primary_monitor()),
                CaptureOptions::default(),
            )?;
            show(&gpu, source, duration)
        }
        other => Err(format!("unknown source {other}: use monitor or synthetic").into()),
    }
}
