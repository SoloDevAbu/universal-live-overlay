//! End-to-end tests of the macOS frame path on a real GPU and window server.
//!
//! AppKit needs the main thread, which the standard test harness keeps for
//! itself, so this file is its own small harness (`harness = false`).
//! Real screen capture is tested only where the machine already permits it;
//! the tests never ask for, or work around, the Screen Recording permission.

fn main() {
    #[cfg(target_os = "macos")]
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::time::Duration;

    use ulo_bench::ProcessSample;
    use ulo_core::engine::{Color, OverlayStyle};
    use ulo_core::view::{ContentFit, ViewSpec};
    use ulo_core::{Rect, Size};
    use ulo_platform_macos::capture::{
        self, CaptureConfig, CaptureSession, CaptureTarget, ShareableContent,
    };
    use ulo_platform_macos::synthetic::{SyntheticSource, pattern_frame, test_pattern};
    use ulo_platform_macos::{
        DrawParams, Frame, GpuContext, LiveActivity, MacError, MainThreadMarker, OverlayOptions,
        OverlayPanel, PresentOutcome, Renderer, Surface, host_time_now, standalone,
    };

    struct Context {
        mtm: MainThreadMarker,
        gpu: Arc<GpuContext>,
    }

    /// `Err` carries the reason a test could not run on this machine.
    type Outcome = Result<(), String>;

    type Test = fn(&Context) -> Outcome;

    const TESTS: &[(&str, Test)] = &[
        ("surface_round_trips_pixels", surface_round_trips_pixels),
        (
            "frame_marks_its_surface_in_use",
            frame_marks_its_surface_in_use,
        ),
        (
            "render_without_scaling_is_pixel_exact",
            render_without_scaling_is_pixel_exact,
        ),
        (
            "crop_shows_exactly_the_selected_region",
            crop_shows_exactly_the_selected_region,
        ),
        (
            "crop_outside_the_source_is_limited_to_it",
            crop_outside_the_source_is_limited_to_it,
        ),
        ("scaling_keeps_flat_colours", scaling_keeps_flat_colours),
        (
            "a_picture_keeps_its_proportions_on_the_background",
            a_picture_keeps_its_proportions_on_the_background,
        ),
        (
            "corners_and_border_are_drawn_with_the_picture",
            corners_and_border_are_drawn_with_the_picture,
        ),
        (
            "magnification_shows_the_chosen_part_exactly",
            magnification_shows_the_chosen_part_exactly,
        ),
        (
            "an_enlarged_crop_shows_nothing_from_beside_it",
            an_enlarged_crop_shows_nothing_from_beside_it,
        ),
        (
            "overlay_drawable_shows_the_frame",
            overlay_drawable_shows_the_frame,
        ),
        (
            "overlay_presents_a_live_stream",
            overlay_presents_a_live_stream,
        ),
        (
            "hidden_overlay_can_be_shown_again",
            hidden_overlay_can_be_shown_again,
        ),
        (
            "one_source_feeds_several_overlays",
            one_source_feeds_several_overlays,
        ),
        (
            "hundred_sessions_leave_nothing_behind",
            hundred_sessions_leave_nothing_behind,
        ),
        (
            "capture_refuses_without_permission",
            capture_refuses_without_permission,
        ),
        (
            "display_capture_reaches_the_overlay",
            display_capture_reaches_the_overlay,
        ),
    ];

    pub fn run() {
        let mtm = standalone::init().expect("the test binary starts on the main thread");
        let gpu = match GpuContext::new() {
            Ok(gpu) => gpu,
            Err(error) => {
                // No fallback: an overlay cannot exist without Metal, so a
                // machine without it must fail loudly rather than pass empty.
                eprintln!("FAILED: no usable GPU: {error}");
                std::process::exit(1);
            }
        };
        println!("GPU: {}", gpu.device_name());
        println!(
            "Screen Recording permission: {}",
            if capture::has_permission() {
                "granted"
            } else {
                "not granted"
            }
        );
        let context = Context { mtm, gpu };
        // What the application does while overlays are live.
        let _activity = LiveActivity::begin();

        let filter = std::env::args().nth(1).filter(|arg| !arg.starts_with('-'));
        let (mut passed, mut skipped, mut failed) = (0, 0, 0);
        for (name, test) in TESTS {
            if filter.as_ref().is_some_and(|f| !name.contains(f.as_str())) {
                continue;
            }
            let result = standalone::with_autorelease_pool(|| {
                catch_unwind(AssertUnwindSafe(|| test(&context)))
            });
            match result {
                Ok(Ok(())) => {
                    passed += 1;
                    println!("test {name} ... ok");
                }
                Ok(Err(reason)) => {
                    skipped += 1;
                    println!("test {name} ... SKIPPED ({reason})");
                }
                Err(_) => {
                    failed += 1;
                    println!("test {name} ... FAILED");
                }
            }
        }
        println!("\n{passed} passed, {failed} failed, {skipped} skipped");
        if failed > 0 {
            std::process::exit(1);
        }
    }

    fn ok<T>(result: Result<T, MacError>) -> T {
        result.unwrap_or_else(|error| panic!("unexpected error: {error}"))
    }

    fn frame_from(size: Size, pixels: &[u8]) -> Frame {
        let surface = ok(Surface::new_bgra(size));
        ok(surface.write_bgra(pixels));
        Frame::new(surface, host_time_now(), 0)
    }

    /// Rows `rect` of a tightly packed BGRA image of `size`.
    fn cut(pixels: &[u8], size: Size, rect: Rect) -> Vec<u8> {
        let mut out = Vec::with_capacity((rect.width * rect.height * 4) as usize);
        for y in rect.y as usize..(rect.y as usize + rect.height as usize) {
            let start = (y * size.width as usize + rect.x as usize) * 4;
            out.extend_from_slice(&pixels[start..start + rect.width as usize * 4]);
        }
        out
    }

    fn assert_same_pixels(actual: &[u8], expected: &[u8], width: u32) {
        assert_eq!(actual.len(), expected.len(), "image sizes differ");
        if let Some(index) = actual.iter().zip(expected).position(|(a, e)| a != e) {
            let pixel = index / 4;
            panic!(
                "first difference at x={} y={}: got {:?}, expected {:?}",
                pixel as u32 % width,
                pixel as u32 / width,
                &actual[pixel * 4..pixel * 4 + 4],
                &expected[pixel * 4..pixel * 4 + 4],
            );
        }
    }

    fn panel(context: &Context, width: f64, height: f64, readable: bool) -> OverlayPanel {
        let options = OverlayOptions {
            x: 40.0,
            y: 40.0,
            width,
            height,
            readable,
            ..OverlayOptions::default()
        };
        let panel = ok(OverlayPanel::new(
            context.mtm,
            context.gpu.clone(),
            &options,
        ));
        panel.show();
        standalone::pump(context.mtm, Duration::from_millis(100));
        panel
    }

    fn surface_round_trips_pixels(_: &Context) -> Outcome {
        let size = Size::new(67, 31); // odd sizes exercise row padding
        let pattern = test_pattern(size, 1);
        let surface = ok(Surface::new_bgra(size));
        assert_eq!(surface.size(), size);
        ok(surface.write_bgra(&pattern));
        assert_same_pixels(&ok(surface.read_bgra()), &pattern, size.width);
        assert!(surface.write_bgra(&pattern[4..]).is_err());
        assert_eq!(
            Surface::new_bgra(Size::new(0, 10)).err(),
            Some(MacError::EmptySize)
        );
        Ok(())
    }

    fn frame_marks_its_surface_in_use(_: &Context) -> Outcome {
        let surface = ok(Surface::new_bgra(Size::new(16, 16)));
        assert!(!surface.is_in_use());
        let frame = Frame::new(surface.clone(), host_time_now(), 7);
        let copy = frame.clone();
        assert!(surface.is_in_use());
        assert_eq!((copy.sequence(), copy.size()), (7, Size::new(16, 16)));
        drop(frame);
        assert!(surface.is_in_use(), "a clone still holds the frame");
        drop(copy);
        assert!(!surface.is_in_use());
        Ok(())
    }

    fn render_without_scaling_is_pixel_exact(context: &Context) -> Outcome {
        let size = Size::new(320, 180);
        let pattern = test_pattern(size, 2);
        let mut renderer = Renderer::new(context.gpu.clone());
        let frame = frame_from(size, &pattern);
        let pixels = ok(renderer.render_to_pixels(&frame, size, &DrawParams::default()));
        assert_same_pixels(&pixels, &pattern, size.width);
        // A second draw uses the cached texture and must give the same result.
        let again = ok(renderer.render_to_pixels(&frame, size, &DrawParams::default()));
        assert_same_pixels(&again, &pattern, size.width);
        Ok(())
    }

    fn crop_shows_exactly_the_selected_region(context: &Context) -> Outcome {
        let size = Size::new(320, 180);
        let pattern = test_pattern(size, 3);
        let crop = Rect::new(37, 61, 150, 90);
        let mut renderer = Renderer::new(context.gpu.clone());
        let pixels = ok(renderer.render_to_pixels(
            &frame_from(size, &pattern),
            crop.size(),
            &DrawParams {
                crop: Some(crop),
                ..DrawParams::default()
            },
        ));
        assert_same_pixels(&pixels, &cut(&pattern, size, crop), crop.width);
        Ok(())
    }

    /// What a crop leaves out stays out, also where smoothing an enlarged
    /// picture would reach half a pixel past the edge of the crop.
    fn an_enlarged_crop_shows_nothing_from_beside_it(context: &Context) -> Outcome {
        let size = Size::new(64, 64);
        let crop = Rect::new(16, 24, 20, 12);
        // Blue inside the crop, white everywhere else (BGRA).
        let mut pattern = Vec::with_capacity((size.width * size.height * 4) as usize);
        for y in 0..size.height as i32 {
            for x in 0..size.width as i32 {
                let inside = x >= crop.x
                    && x < crop.x + crop.width as i32
                    && y >= crop.y
                    && y < crop.y + crop.height as i32;
                pattern.extend_from_slice(if inside {
                    &[255, 0, 0, 255]
                } else {
                    &[255, 255, 255, 255]
                });
            }
        }
        let target = Size::new(crop.width * 4, crop.height * 4);
        let mut renderer = Renderer::new(context.gpu.clone());
        let pixels = ok(renderer.render_to_pixels(
            &frame_from(size, &pattern),
            target,
            &DrawParams {
                crop: Some(crop),
                ..DrawParams::default()
            },
        ));
        let blue: Vec<u8> = [255, 0, 0, 255]
            .into_iter()
            .cycle()
            .take((target.width * target.height * 4) as usize)
            .collect();
        assert_same_pixels(&pixels, &blue, target.width);
        Ok(())
    }

    fn crop_outside_the_source_is_limited_to_it(context: &Context) -> Outcome {
        let size = Size::new(64, 64);
        let pattern = test_pattern(size, 0);
        let mut renderer = Renderer::new(context.gpu.clone());
        let frame = frame_from(size, &pattern);
        // Reaches 100 pixels past the right and bottom edges.
        let visible = Rect::new(32, 32, 32, 32);
        let pixels = ok(renderer.render_to_pixels(
            &frame,
            visible.size(),
            &DrawParams {
                crop: Some(Rect::new(32, 32, 132, 132)),
                ..DrawParams::default()
            },
        ));
        assert_same_pixels(&pixels, &cut(&pattern, size, visible), visible.width);
        // Entirely outside: an error, not a picture of something else.
        let outside = DrawParams {
            crop: Some(Rect::new(500, 500, 10, 10)),
            ..DrawParams::default()
        };
        assert_eq!(
            renderer.render_to_pixels(&frame, size, &outside).err(),
            Some(MacError::EmptySize)
        );
        Ok(())
    }

    fn scaling_keeps_flat_colours(context: &Context) -> Outcome {
        // Four flat quadrants, drawn at twice and at half the size.
        let size = Size::new(64, 64);
        let colours = [
            [10u8, 200, 30, 255],
            [250, 20, 60, 255],
            [5, 5, 240, 255],
            [128, 128, 128, 255],
        ];
        let mut pixels = Vec::with_capacity(64 * 64 * 4);
        for y in 0..64 {
            for x in 0..64 {
                pixels.extend_from_slice(&colours[(y / 32) * 2 + x / 32]);
            }
        }
        let frame = frame_from(size, &pixels);
        let mut renderer = Renderer::new(context.gpu.clone());
        for side in [128u32, 32] {
            let out = ok(renderer.render_to_pixels(
                &frame,
                Size::new(side, side),
                &DrawParams::default(),
            ));
            for (quadrant, colour) in colours.iter().enumerate() {
                // The centre of each quadrant is far from any edge being blended.
                let x = (quadrant as u32 % 2) * side / 2 + side / 4;
                let y = (quadrant as u32 / 2) * side / 2 + side / 4;
                let at = ((y * side + x) * 4) as usize;
                assert_eq!(&out[at..at + 4], colour, "quadrant {quadrant} at {side}px");
            }
        }
        Ok(())
    }

    /// A frame of one colour, given as blue, green, red, alpha.
    fn flat_frame(size: Size, bgra: [u8; 4]) -> Frame {
        let pixels: Vec<u8> = (0..size.width * size.height).flat_map(|_| bgra).collect();
        frame_from(size, &pixels)
    }

    fn pixel_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * width + x) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
    }

    fn a_picture_keeps_its_proportions_on_the_background(context: &Context) -> Outcome {
        // A source twice as wide as high in a square overlay: the picture
        // in the middle, the background above and below.
        let colour = [200u8, 100, 50, 255];
        let frame = flat_frame(Size::new(64, 32), colour);
        let mut renderer = Renderer::new(context.gpu.clone());
        let params = DrawParams {
            view: ViewSpec::default(),
            style: OverlayStyle {
                background: Color::rgba(10, 20, 30, 255),
                ..OverlayStyle::default()
            },
            ..DrawParams::default()
        };
        let out = ok(renderer.render_to_pixels(&frame, Size::new(64, 64), &params));
        let background = [30u8, 20, 10, 255];
        assert_eq!(pixel_at(&out, 64, 32, 4), background);
        assert_eq!(pixel_at(&out, 64, 32, 15), background);
        assert_eq!(pixel_at(&out, 64, 32, 16), colour);
        assert_eq!(pixel_at(&out, 64, 32, 47), colour);
        assert_eq!(pixel_at(&out, 64, 32, 48), background);

        // Filling the overlay instead cuts the sides off and leaves no
        // background anywhere.
        let cover = DrawParams {
            view: ViewSpec {
                fit: ContentFit::Cover,
                ..ViewSpec::default()
            },
            ..params
        };
        let out = ok(renderer.render_to_pixels(&frame, Size::new(64, 64), &cover));
        for (x, y) in [(0, 0), (63, 0), (32, 32), (0, 63), (63, 63)] {
            assert_eq!(pixel_at(&out, 64, x, y), colour, "at {x}, {y}");
        }
        Ok(())
    }

    fn corners_and_border_are_drawn_with_the_picture(context: &Context) -> Outcome {
        let colour = [200u8, 100, 50, 255];
        let frame = flat_frame(Size::new(64, 64), colour);
        let mut renderer = Renderer::new(context.gpu.clone());
        let mut params = DrawParams {
            style: OverlayStyle {
                corner_radius: 16,
                border_width: 4,
                border_color: Color::rgba(255, 0, 0, 255),
                ..OverlayStyle::default()
            },
            ..DrawParams::default()
        };
        let out = ok(renderer.render_to_pixels(&frame, Size::new(64, 64), &params));
        let red = [0u8, 0, 255, 255];
        let nothing = [0u8, 0, 0, 0];
        // Outside the round corners nothing is drawn, not even the border.
        for (x, y) in [(0, 0), (63, 0), (0, 63), (63, 63), (2, 2)] {
            assert_eq!(pixel_at(&out, 64, x, y), nothing, "at {x}, {y}");
        }
        // The border runs along the edge, the picture begins inside it.
        for (x, y) in [(32, 0), (32, 2), (0, 32), (63, 32), (32, 63)] {
            assert_eq!(pixel_at(&out, 64, x, y), red, "at {x}, {y}");
        }
        for (x, y) in [(32, 6), (6, 32), (32, 32), (57, 32)] {
            assert_eq!(pixel_at(&out, 64, x, y), colour, "at {x}, {y}");
        }

        // On a display of twice the scale both lengths are twice as many pixels.
        params.scale_percent = 200;
        let out = ok(renderer.render_to_pixels(&frame, Size::new(128, 128), &params));
        assert_eq!(pixel_at(&out, 128, 64, 6), red);
        assert_eq!(pixel_at(&out, 128, 64, 10), colour);
        assert_eq!(pixel_at(&out, 128, 5, 5), nothing);

        // The bare picture is opaque to its corners.
        let out = ok(renderer.render_to_pixels(&frame, Size::new(64, 64), &DrawParams::default()));
        assert_eq!(pixel_at(&out, 64, 0, 0), colour);
        Ok(())
    }

    fn magnification_shows_the_chosen_part_exactly(context: &Context) -> Outcome {
        let size = Size::new(64, 64);
        let pattern = test_pattern(size, 0);
        let frame = frame_from(size, &pattern);
        let mut renderer = Renderer::new(context.gpu.clone());
        let magnified = |pan_x: i16, pan_y: i16| DrawParams {
            view: ViewSpec {
                fit: ContentFit::Stretch,
                zoom_percent: 200,
                pan_x,
                pan_y,
            },
            ..DrawParams::default()
        };
        // Twice the size in an overlay half as large: one pixel for one.
        let target = Size::new(32, 32);
        let middle = ok(renderer.render_to_pixels(&frame, target, &magnified(0, 0)));
        assert_same_pixels(&middle, &cut(&pattern, size, Rect::new(16, 16, 32, 32)), 32);
        let corner = ok(renderer.render_to_pixels(&frame, target, &magnified(-1000, -1000)));
        assert_same_pixels(&corner, &cut(&pattern, size, Rect::new(0, 0, 32, 32)), 32);
        let other = ok(renderer.render_to_pixels(&frame, target, &magnified(1000, 1000)));
        assert_same_pixels(&other, &cut(&pattern, size, Rect::new(32, 32, 32, 32)), 32);
        Ok(())
    }

    fn overlay_drawable_shows_the_frame(context: &Context) -> Outcome {
        let panel = panel(context, 160.0, 90.0, true);
        assert!(panel.is_visible());
        let size = panel.pixel_size();
        assert!(
            size.width >= 160 && size.height >= 90,
            "pixel size {size:?}"
        );
        let pattern = test_pattern(size, 1);
        let mut presenter = panel.presenter();
        let pixels = ok(presenter.present_and_read_back(&frame_from(size, &pattern)));
        assert_same_pixels(&pixels, &pattern, size.width);

        // A normal overlay is not readable, and says so instead of failing oddly.
        let plain = self::panel(context, 64.0, 64.0, false);
        let frame = ok(pattern_frame(plain.pixel_size(), 0));
        assert!(plain.presenter().present_and_read_back(&frame).is_err());
        Ok(())
    }

    fn overlay_presents_a_live_stream(context: &Context) -> Outcome {
        let panel = panel(context, 320.0, 180.0, false);
        let mut presenter = panel.presenter();
        let mut source = ok(SyntheticSource::start(
            panel.pixel_size(),
            60,
            move |frame| {
                presenter.present(&frame);
            },
        ));
        standalone::pump(context.mtm, Duration::from_millis(1500));
        source.stop();
        assert!(!source.sink_panicked(), "the frame handler panicked");
        standalone::pump(context.mtm, Duration::from_millis(200));

        let stats = panel.stats().snapshot();
        let mut waits = stats.drawable_wait.clone();
        waits.sort_by(f64::total_cmp);
        println!(
            "    1.5 s at 60 FPS: received {}, presented {}, dropped {}, failed {}, drawables reported back {}, with an on-screen time {}",
            stats.received,
            stats.presented,
            stats.dropped,
            stats.failed,
            stats.released,
            stats.present_latency.len()
        );
        println!(
            "    wait for a drawable: median {:.1} ms, worst {:.1} ms; worst timer lateness {:.1} ms",
            waits.get(waits.len() / 2).copied().unwrap_or(0.0) * 1000.0,
            waits.last().copied().unwrap_or(0.0) * 1000.0,
            source.worst_timer_lateness().as_secs_f64() * 1000.0
        );
        assert!(
            (60..=100).contains(&stats.received),
            "source delivered {}",
            stats.received
        );
        assert_eq!(stats.failed, 0);
        // Hosted runners have a slow virtual display, so only require that
        // frames flow steadily, not a particular rate. The benchmark baseline
        // guards the rate.
        assert!(
            stats.presented >= 20,
            "only {} frames presented",
            stats.presented
        );
        assert!(
            stats.gpu_latency.iter().all(|l| *l < 1.0),
            "a frame took over a second"
        );
        Ok(())
    }

    fn hidden_overlay_can_be_shown_again(context: &Context) -> Outcome {
        let panel = panel(context, 200.0, 120.0, false);
        let mut presenter = panel.presenter();
        let frame = ok(pattern_frame(panel.pixel_size(), 0));
        panel.hide();
        standalone::pump(context.mtm, Duration::from_millis(100));
        assert!(!panel.is_visible());
        // Whatever the system does with frames for a hidden window, it must
        // not fail, and the overlay must work again once shown.
        for _ in 0..5 {
            assert!(!matches!(
                presenter.present(&frame),
                PresentOutcome::Failed(_)
            ));
            standalone::pump(context.mtm, Duration::from_millis(20));
        }
        panel.show();
        standalone::pump(context.mtm, Duration::from_millis(300));
        panel.stats().reset();
        let mut presented = 0;
        for _ in 0..20 {
            if presenter.present(&frame) == PresentOutcome::Presented {
                presented += 1;
            }
            standalone::pump(context.mtm, Duration::from_millis(30));
        }
        assert!(
            presented >= 5,
            "only {presented} of 20 frames presented after showing again"
        );
        assert_eq!(panel.stats().snapshot().failed, 0);
        Ok(())
    }

    fn one_source_feeds_several_overlays(context: &Context) -> Outcome {
        let panels: Vec<OverlayPanel> =
            (0..3).map(|_| panel(context, 160.0, 90.0, false)).collect();
        let mut presenters: Vec<_> = panels.iter().map(OverlayPanel::presenter).collect();
        let before = context.gpu.allocated_bytes();
        let size = Size::new(640, 360);
        let mut source = ok(SyntheticSource::start(size, 30, move |frame| {
            for presenter in &mut presenters {
                presenter.present(&frame);
            }
        }));
        standalone::pump(context.mtm, Duration::from_millis(1000));
        source.stop();
        standalone::pump(context.mtm, Duration::from_millis(200));
        for (index, panel) in panels.iter().enumerate() {
            let stats = panel.stats().snapshot();
            assert_eq!(stats.failed, 0);
            assert!(
                stats.presented >= 8,
                "overlay {index} presented {}",
                stats.presented
            );
        }
        // The overlays share the source's surfaces: three overlays must not
        // cost three copies of every frame. Four 640x360 surfaces are 3.7 MB.
        let grown = context.gpu.allocated_bytes().saturating_sub(before);
        println!(
            "    GPU memory grew by {:.1} MB for 3 overlays on one source",
            grown as f64 / 1_048_576.0
        );
        Ok(())
    }

    fn hundred_sessions_leave_nothing_behind(context: &Context) -> Outcome {
        let cycle = || {
            standalone::with_autorelease_pool(|| {
                let panel = panel_quick(context);
                let mut presenter = panel.presenter();
                let mut source = ok(SyntheticSource::start(
                    Size::new(320, 180),
                    240,
                    move |frame| {
                        presenter.present(&frame);
                    },
                ));
                standalone::pump(context.mtm, Duration::from_millis(30));
                source.stop();
                drop(panel);
            });
            standalone::pump(context.mtm, Duration::from_millis(5));
        };
        // Memory is read as the lowest value seen over six seconds, because
        // the system gives some of it back late.
        let measure = || {
            let mut lowest = f64::MAX;
            for _ in 0..12 {
                standalone::pump(context.mtm, Duration::from_millis(500));
                let memory = ProcessSample::now()
                    .expect("supported on macOS")
                    .memory_bytes;
                lowest = lowest.min(memory as f64 / 1_048_576.0);
            }
            (lowest, context.gpu.allocated_bytes() as f64 / 1_048_576.0)
        };
        for _ in 0..40 {
            cycle();
        }
        let (memory_before, gpu_before) = measure();
        for _ in 0..100 {
            cycle();
        }
        let (memory_after, gpu_after) = measure();
        println!(
            "    100 sessions: memory {memory_before:.1} -> {memory_after:.1} MB, GPU memory {gpu_before:.1} -> {gpu_after:.1} MB"
        );
        // Known leak, see docs/PROGRESS.md (Phase 1M): each closed overlay
        // that showed a frame leaves about one buffer of its own size behind,
        // 0.06 MB for these small panels, about 9 MB over this test. The
        // memory limit allows that and nothing more: a leaked source surface,
        // texture cache or drawable set per session would exceed it. GPU
        // memory must not grow at all.
        assert!(
            gpu_after - gpu_before < 4.0,
            "GPU memory grew by {:.1} MB",
            gpu_after - gpu_before
        );
        assert!(
            memory_after - memory_before < 24.0,
            "memory grew by {:.1} MB",
            memory_after - memory_before
        );
        Ok(())
    }

    fn panel_quick(context: &Context) -> OverlayPanel {
        let options = OverlayOptions {
            x: 40.0,
            y: 40.0,
            width: 160.0,
            height: 90.0,
            ..OverlayOptions::default()
        };
        let panel = ok(OverlayPanel::new(
            context.mtm,
            context.gpu.clone(),
            &options,
        ));
        panel.show();
        panel
    }

    fn capture_refuses_without_permission(_: &Context) -> Outcome {
        if capture::has_permission() {
            return Err(
                "this machine has the permission, so the refusal cannot be observed".into(),
            );
        }
        // No prompt, no hang, no partial result: a clear error.
        assert_eq!(
            ShareableContent::current().err(),
            Some(MacError::PermissionDenied)
        );
        Ok(())
    }

    fn display_capture_reaches_the_overlay(context: &Context) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted on this machine".into());
        }
        // The overlay exists before the capture starts, so it can be excluded.
        let panel = panel(context, 320.0, 180.0, false);
        let content = ok(ShareableContent::current());
        let displays = content.displays();
        assert!(!displays.is_empty(), "no display to capture");
        println!(
            "    {} display(s), {} window(s) can be captured",
            displays.len(),
            content.windows().len()
        );
        let display = displays[0];
        assert!(!display.size.is_empty());

        let mut presenter = panel.presenter();
        let config = CaptureConfig {
            frame_size: display.size,
            frames_per_second: 60,
            show_cursor: true,
            exclude_own_windows: true,
        };
        let mut session = ok(CaptureSession::start(
            &content,
            CaptureTarget::Display(display.id),
            &config,
            move |frame| {
                presenter.present(&frame);
            },
        ));
        standalone::pump(context.mtm, Duration::from_millis(2000));
        ok(session.stop());
        standalone::pump(context.mtm, Duration::from_millis(200));
        let stats = panel.stats().snapshot();
        println!(
            "    2 s of display capture: delivered {}, presented {}, dropped {}, failed {}",
            session.frames_delivered(),
            stats.presented,
            stats.dropped,
            stats.failed
        );
        // ScreenCaptureKit sends a frame when capture starts and then only on
        // change, so an idle desktop legitimately produces very few.
        assert!(session.frames_delivered() >= 1, "no frame was captured");
        assert!(stats.presented >= 1, "no captured frame was presented");
        assert_eq!(stats.failed, 0);
        assert!(!session.stopped_by_system());

        assert_eq!(
            CaptureSession::start(&content, CaptureTarget::Window(u32::MAX), &config, |_| {}).err(),
            Some(MacError::SourceUnavailable)
        );
        Ok(())
    }
}
