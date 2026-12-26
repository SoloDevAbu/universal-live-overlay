//! Pixel correctness of the renderer: a known pattern goes through the same
//! draw path as live frames and is read back from the swap chain.
#![cfg(windows)]

mod support;

use support::close_to;
use ulo_platform_windows::diagnostics::{Image, read_texture};
use ulo_platform_windows::{
    AdapterPreference, FrameSource, GpuDevice, Overlay, OverlayConfig, PixelSize, SourceCrop,
    SyntheticPattern, SyntheticSource, WindowRect,
};

const RED: [u8; 3] = SyntheticPattern::QUADRANT_COLORS[0];
const GREEN: [u8; 3] = SyntheticPattern::QUADRANT_COLORS[1];
const BLUE: [u8; 3] = SyntheticPattern::QUADRANT_COLORS[2];
const YELLOW: [u8; 3] = SyntheticPattern::QUADRANT_COLORS[3];

/// The software renderer gives the same pixels on every machine.
fn gpu() -> GpuDevice {
    GpuDevice::new(AdapterPreference::Software).expect("create device")
}

fn overlay<'gpu>(
    gpu: &'gpu GpuDevice,
    source: PixelSize,
    window: PixelSize,
) -> Overlay<'gpu, SyntheticSource> {
    let source =
        SyntheticSource::new(gpu, source, 60, SyntheticPattern::Quadrants).expect("source");
    let rect = WindowRect {
        x: 40,
        y: 40,
        width: window.width,
        height: window.height,
    };
    Overlay::new(gpu, source, OverlayConfig::new(rect)).expect("overlay")
}

fn drawn<S: FrameSource>(gpu: &GpuDevice, overlay: &mut Overlay<'_, S>) -> Image {
    assert!(
        overlay.draw_next().expect("draw").is_some(),
        "the source produced no frame"
    );
    let buffer = overlay.surface().back_buffer().expect("back buffer");
    read_texture(gpu, &buffer).expect("read back")
}

/// Asserts the colours at the centres of the image's four quadrants.
fn assert_quadrants(image: &Image, expected: [[u8; 3]; 4]) {
    let PixelSize { width, height } = image.size();
    let points = [
        (width / 4, height / 4),
        (width * 3 / 4, height / 4),
        (width / 4, height * 3 / 4),
        (width * 3 / 4, height * 3 / 4),
    ];
    for ((x, y), expected) in points.into_iter().zip(expected) {
        let actual = image.rgba(x, y).expect("inside the image");
        assert!(
            close_to(actual, expected, 1),
            "pixel {x},{y}: {actual:?} is not {expected:?}"
        );
        assert_eq!(actual[3], 255, "pixel {x},{y} is not opaque");
    }
}

#[test]
fn a_frame_is_drawn_unchanged_at_its_own_size() {
    let gpu = gpu();
    let size = PixelSize::new(256, 256);
    let mut overlay = overlay(&gpu, size, size);
    let image = drawn(&gpu, &mut overlay);
    assert_eq!(image.size(), size);
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
    // Without scaling, the pixels on both sides of the quadrant border are exact.
    assert_eq!(image.rgba(127, 127), Some([255, 0, 0, 255]));
    assert_eq!(image.rgba(128, 128), Some([255, 255, 0, 255]));
}

#[test]
fn a_frame_is_scaled_down_to_the_window() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(1920, 1080), PixelSize::new(320, 180));
    let image = drawn(&gpu, &mut overlay);
    assert_eq!(image.size(), PixelSize::new(320, 180));
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
}

#[test]
fn a_frame_is_scaled_up_to_the_window() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(64, 64), PixelSize::new(400, 300));
    let image = drawn(&gpu, &mut overlay);
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
}

#[test]
fn a_crop_shows_only_the_chosen_part() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(200, 200));

    // The bottom-right quadrant fills the window.
    overlay.set_crop(Some(SourceCrop {
        x: 128,
        y: 128,
        width: 128,
        height: 128,
    }));
    assert_quadrants(&drawn(&gpu, &mut overlay), [YELLOW; 4]);

    // The top half shows the two upper colours side by side.
    overlay.set_crop(Some(SourceCrop {
        x: 0,
        y: 0,
        width: 256,
        height: 128,
    }));
    assert_quadrants(&drawn(&gpu, &mut overlay), [RED, GREEN, RED, GREEN]);

    // A region centred on the middle shows all four again.
    overlay.set_crop(Some(SourceCrop {
        x: 64,
        y: 64,
        width: 128,
        height: 128,
    }));
    assert_quadrants(&drawn(&gpu, &mut overlay), [RED, GREEN, BLUE, YELLOW]);
}

#[test]
fn the_surface_follows_the_window_size() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(100, 100));
    assert_eq!(drawn(&gpu, &mut overlay).size(), PixelSize::new(100, 100));

    overlay
        .window()
        .set_rect(WindowRect {
            x: 40,
            y: 40,
            width: 300,
            height: 150,
        })
        .expect("resize window");
    let image = drawn(&gpu, &mut overlay);
    assert_eq!(image.size(), PixelSize::new(300, 150));
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
}

#[test]
fn a_resized_window_is_filled_before_the_next_frame() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(100, 100));
    overlay.render_next().expect("render").expect("a frame");
    overlay
        .window()
        .set_rect(WindowRect {
            x: 40,
            y: 40,
            width: 300,
            height: 150,
        })
        .expect("resize window");
    // No new frame yet: the buffers keep their size and the picture is stretched.
    overlay.follow_window_size().expect("stretch");
    assert_eq!(overlay.surface().size(), PixelSize::new(100, 100));
    assert_eq!(overlay.surface().stretch(), [3.0, 1.5]);
    // The next frame is drawn at the new size, and the stretch is gone.
    let image = drawn(&gpu, &mut overlay);
    assert_eq!(image.size(), PixelSize::new(300, 150));
    assert_eq!(overlay.surface().stretch(), [1.0, 1.0]);
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
    // Following the window again changes nothing.
    overlay.follow_window_size().expect("stretch");
    assert_eq!(overlay.surface().stretch(), [1.0, 1.0]);
}

#[test]
fn a_crop_outside_the_source_does_not_stop_the_overlay() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(200, 200));
    overlay.set_crop(Some(SourceCrop {
        x: 1000,
        y: 1000,
        width: 50,
        height: 50,
    }));
    assert_quadrants(&drawn(&gpu, &mut overlay), [RED, GREEN, BLUE, YELLOW]);
    assert!(overlay.render_next().expect("render").is_some());
}

#[test]
fn frames_are_presented() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(128, 128));
    for _ in 0..5 {
        let presented = overlay.render_next().expect("render").expect("a frame");
        assert!(presented.presented_at >= presented.source_time);
    }
    assert_eq!(overlay.source().frames_generated(), 5);
}

#[test]
fn the_overlay_loop_presents_at_the_source_rate() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(128, 128));
    let mut frames = 0u32;
    overlay
        .run_for(std::time::Duration::from_secs(1), |_| frames += 1)
        .expect("run");
    // 60 frames are due in one second. How many reach the screen depends on
    // the machine's compositor, which on a GPU-less CI runner manages about
    // 45. A loop that bursts ends above this range and one that stalls below.
    assert!((15..=62).contains(&frames), "{frames} frames in one second");
}

#[test]
fn zero_sizes_are_rejected() {
    let gpu = gpu();
    assert!(
        SyntheticSource::new(&gpu, PixelSize::new(0, 10), 60, SyntheticPattern::Quadrants).is_err()
    );
    assert!(
        SyntheticSource::new(&gpu, PixelSize::new(10, 10), 0, SyntheticPattern::Quadrants).is_err()
    );
    let source = SyntheticSource::new(
        &gpu,
        PixelSize::new(10, 10),
        60,
        SyntheticPattern::Quadrants,
    )
    .expect("source");
    let rect = WindowRect {
        x: 0,
        y: 0,
        width: 0,
        height: 10,
    };
    assert!(Overlay::new(&gpu, source, OverlayConfig::new(rect)).is_err());
}
