//! Shows one live overlay for a few seconds and prints what it measured.
//!
//! ```text
//! cargo run -p ulo-platform-macos --example live_overlay -- [--synthetic] [--request-permission] [--seconds N]
//! ```
//!
//! By default it mirrors the main display. Without the Screen Recording
//! permission, or with `--synthetic`, it shows generated frames instead.

fn main() {
    #[cfg(target_os = "macos")]
    if let Err(message) = macos::run() {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::time::Duration;

    use ulo_core::Size;
    use ulo_platform_macos::capture::{
        self, CaptureConfig, CaptureSession, CaptureTarget, ShareableContent,
    };
    use ulo_platform_macos::synthetic::SyntheticSource;
    use ulo_platform_macos::{GpuContext, LiveActivity, OverlayOptions, OverlayPanel, standalone};

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let flag = |name: &str| args.iter().any(|a| a == name);
        let seconds = args
            .iter()
            .position(|a| a == "--seconds")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(10);

        let mtm = standalone::init().ok_or("must be started on the main thread")?;
        let gpu = GpuContext::new().map_err(|e| e.to_string())?;
        println!("GPU: {}", gpu.device_name());

        if flag("--request-permission") && !capture::has_permission() {
            capture::request_permission();
            println!("If you just granted Screen Recording, start the example again.");
        }

        let panel =
            OverlayPanel::new(mtm, gpu, &OverlayOptions::default()).map_err(|e| e.to_string())?;
        panel.show();
        let _activity = LiveActivity::begin();
        let mut presenter = panel.presenter();

        // Whichever source runs is kept alive until the end of the function.
        let (_capture, _synthetic);
        if !flag("--synthetic") && capture::has_permission() {
            let content = ShareableContent::current().map_err(|e| e.to_string())?;
            let display = *content.displays().first().ok_or("no display found")?;
            println!(
                "Mirroring display {} ({}x{} points)",
                display.id, display.size.width, display.size.height
            );
            let config = CaptureConfig {
                frame_size: panel.pixel_size(),
                frames_per_second: 60,
                show_cursor: true,
                exclude_own_windows: true,
            };
            _capture = Some(
                CaptureSession::start(
                    &content,
                    CaptureTarget::Display(display.id),
                    &config,
                    move |frame| {
                        presenter.present(&frame);
                    },
                )
                .map_err(|e| e.to_string())?,
            );
            _synthetic = None;
        } else {
            println!("Showing generated frames (no Screen Recording permission, or --synthetic)");
            _synthetic = Some(
                SyntheticSource::start(Size::new(1280, 720), 60, move |frame| {
                    presenter.present(&frame);
                })
                .map_err(|e| e.to_string())?,
            );
            _capture = None;
        }

        standalone::pump(mtm, Duration::from_secs(seconds));
        let stats = panel.stats().snapshot();
        println!(
            "{seconds} s: received {}, presented {}, dropped {}, failed {}",
            stats.received,
            stats.presented(),
            stats.dropped,
            stats.failed
        );
        Ok(())
    }
}
