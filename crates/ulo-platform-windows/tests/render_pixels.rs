//! Pixel correctness of the renderer: a known pattern goes through the same
//! draw path as live frames and is read back from the swap chain.
#![cfg(windows)]

mod support;

use support::close_to;
use ulo_core::engine::{Color, OverlayStyle};
use ulo_core::view::{ContentFit, ViewSpec};
use ulo_platform_windows::diagnostics::{Image, read_texture};
use ulo_platform_windows::{
    AdapterPreference, DrawLook, FrameSource, GpuDevice, Overlay, OverlayConfig, PixelSize,
    SourceCrop, SyntheticPattern, SyntheticSource, WindowRect,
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

/// What a crop leaves out stays out, also where smoothing an enlarged
/// picture would reach half a pixel past the edge of the crop.
#[test]
fn an_enlarged_crop_shows_nothing_from_beside_it() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(512, 512));
    // The bottom-right quadrant, four times as large.
    overlay.set_crop(Some(SourceCrop {
        x: 128,
        y: 128,
        width: 128,
        height: 128,
    }));
    let image = drawn(&gpu, &mut overlay);
    // Along the two edges where the other quadrants begin.
    for (x, y) in [(0, 0), (1, 1), (0, 300), (300, 0), (0, 511), (511, 0)] {
        assert_eq!(
            image.rgba(x, y),
            Some([255, 255, 0, 255]),
            "pixel {x},{y} has colour from beside the crop"
        );
    }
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

fn look(view: ViewSpec, style: OverlayStyle) -> DrawLook {
    DrawLook {
        view,
        style,
        scale_percent: 100,
    }
}

fn stretch() -> ViewSpec {
    ViewSpec {
        fit: ContentFit::Stretch,
        ..ViewSpec::default()
    }
}

#[test]
fn a_contained_picture_keeps_its_proportions_and_the_rest_is_background() {
    let gpu = gpu();
    // A square source in a wide window: bars left and right.
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(400, 200));
    let style = OverlayStyle {
        background: Color::rgba(0, 0, 255, 128),
        ..OverlayStyle::default()
    };
    overlay.set_look(look(ViewSpec::default(), style));
    let image = drawn(&gpu, &mut overlay);
    // The picture is 200 wide in the middle, from 100 to 300.
    assert_eq!(image.rgba(150, 50), Some([255, 0, 0, 255]));
    assert_eq!(image.rgba(250, 150), Some([255, 255, 0, 255]));
    assert_eq!(image.rgba(100, 50), Some([255, 0, 0, 255]));
    assert_eq!(image.rgba(299, 50), Some([0, 255, 0, 255]));
    // The bars show the background, multiplied by its alpha.
    for x in [0, 50, 99, 300, 399] {
        assert_eq!(image.rgba(x, 100), Some([0, 0, 128, 128]), "at {x}");
    }
}

#[test]
fn a_covering_picture_fills_the_window_and_loses_its_edges() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(400, 200));
    let view = ViewSpec {
        fit: ContentFit::Cover,
        ..ViewSpec::default()
    };
    overlay.set_look(look(view, OverlayStyle::default()));
    let image = drawn(&gpu, &mut overlay);
    // The middle half of the source's height fills the window.
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
    assert_eq!(image.rgba(0, 0), Some([255, 0, 0, 255]));
    assert_eq!(image.rgba(399, 199), Some([255, 255, 0, 255]));
}

#[test]
fn zoom_and_pan_pick_the_part_that_is_magnified() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(200, 200));
    let zoomed = |pan_x, pan_y| {
        look(
            ViewSpec {
                zoom_percent: 200,
                pan_x,
                pan_y,
                ..stretch()
            },
            OverlayStyle::default(),
        )
    };
    // Twice the size, panned into a corner: one quadrant fills the window.
    overlay.set_look(zoomed(-1000, -1000));
    assert_quadrants(&drawn(&gpu, &mut overlay), [RED; 4]);
    overlay.set_look(zoomed(1000, -1000));
    assert_quadrants(&drawn(&gpu, &mut overlay), [GREEN; 4]);
    overlay.set_look(zoomed(1000, 1000));
    assert_quadrants(&drawn(&gpu, &mut overlay), [YELLOW; 4]);
    // Not panned: the middle, so all four again.
    overlay.set_look(zoomed(0, 0));
    assert_quadrants(&drawn(&gpu, &mut overlay), [RED, GREEN, BLUE, YELLOW]);
}

#[test]
fn round_corners_are_cut_out_and_the_border_runs_along_the_edge() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(200, 200));
    let style = OverlayStyle {
        corner_radius: 40,
        border_width: 6,
        border_color: Color::rgba(255, 255, 255, 255),
        ..OverlayStyle::default()
    };
    overlay.set_look(look(stretch(), style));
    let image = drawn(&gpu, &mut overlay);
    // Outside the round corners there is nothing at all.
    for (x, y) in [(0, 0), (199, 0), (0, 199), (199, 199), (5, 5)] {
        assert_eq!(image.rgba(x, y), Some([0, 0, 0, 0]), "corner at {x}, {y}");
    }
    // Along the straight edges the border is solid.
    for (x, y) in [(100, 0), (100, 4), (0, 100), (196, 100), (100, 199)] {
        assert_eq!(
            image.rgba(x, y),
            Some([255, 255, 255, 255]),
            "border at {x}, {y}"
        );
    }
    // Inside the border the picture is untouched.
    // In the top-left quarter of the source, which is red.
    assert_eq!(image.rgba(50, 8), Some([255, 0, 0, 255]));
    assert_quadrants(&image, [RED, GREEN, BLUE, YELLOW]);
    // The corner follows the circle: on its diagonal, the edge is at
    // 40 - 40 / sqrt(2), about 11.7 pixels in. Border from there, 6 wide.
    assert_eq!(image.rgba(10, 10), Some([0, 0, 0, 0]));
    assert_eq!(image.rgba(14, 14), Some([255, 255, 255, 255]));
    assert_eq!(image.rgba(18, 18), Some([255, 0, 0, 255]));
}

#[test]
fn lengths_of_the_style_grow_with_the_monitors_scale() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(200, 200));
    let style = OverlayStyle {
        border_width: 4,
        border_color: Color::rgba(255, 255, 255, 255),
        ..OverlayStyle::default()
    };
    overlay.set_look(DrawLook {
        view: stretch(),
        style,
        scale_percent: 200,
    });
    let image = drawn(&gpu, &mut overlay);
    assert_eq!(image.rgba(50, 7), Some([255, 255, 255, 255]));
    // In the top-left quarter of the source, which is red.
    assert_eq!(image.rgba(50, 8), Some([255, 0, 0, 255]));
}

#[test]
fn a_bare_overlay_is_opaque_to_its_very_corners() {
    let gpu = gpu();
    let mut overlay = overlay(&gpu, PixelSize::new(256, 256), PixelSize::new(200, 200));
    overlay.set_look(look(ViewSpec::default(), OverlayStyle::default()));
    let image = drawn(&gpu, &mut overlay);
    assert_eq!(image.rgba(0, 0), Some([255, 0, 0, 255]));
    assert_eq!(image.rgba(199, 199), Some([255, 255, 0, 255]));
}
