//! What a backend's shader needs to draw one frame of an overlay with its
//! fit, magnification, corners, border and background. Both backends draw
//! with the same numbers, so an overlay looks the same on either system.

use crate::engine::OverlayStyle;
use crate::geometry::{Rect, Size};
use crate::interact::scaled;
use crate::view::{ViewSpec, layout};

/// How many floats [`draw_constants`] returns: six groups of four.
pub const DRAW_CONSTANTS: usize = 24;

/// The constants of one draw call:
///
/// - the part of the texture that is drawn, in texture coordinates from 0
///   to 1: offset x, y, then extent x, y;
/// - where it goes on the target, in pixels: origin x, y, then width, height;
/// - the target's width and height, the corner radius and the border
///   width, in pixels;
/// - the border colour, premultiplied;
/// - the background colour, premultiplied;
/// - the limits of the texture coordinates: smallest x, y, then largest x,
///   y. They lie half a texel inside the drawn part, so that smoothing
///   never mixes in a texel next to it: what a crop leaves out stays out,
///   also along the edge of an enlarged picture.
///
/// `texture` is the size of the whole texture, `shown` the part of it to
/// show (the content, or the crop inside it), `target` the size of the
/// overlay's picture, and `scale_percent` the scale of the monitor the
/// overlay is on. `None` when there is nothing to draw.
pub fn draw_constants(
    texture: Size,
    shown: Rect,
    target: Size,
    view: &ViewSpec,
    style: &OverlayStyle,
    scale_percent: u32,
) -> Option<[f32; DRAW_CONSTANTS]> {
    if texture.is_empty() {
        return None;
    }
    let layout = layout(shown, target, view)?;
    let (source, dest) = (layout.source, layout.dest);
    let (texture_width, texture_height) = (texture.width as f32, texture.height as f32);
    let half = target.width.min(target.height) / 2;
    let radius = scaled(u32::from(style.corner_radius), scale_percent).min(half);
    let border = scaled(u32::from(style.border_width), scale_percent).min(half);
    let border_color = style.border_color.premultiplied();
    let background = style.background.premultiplied();
    // Centres of the first and the last texel shown. A part thinner than
    // a texel is sampled at its middle.
    let limits = |start: f64, extent: f64, whole: f32| -> (f32, f32) {
        let (low, high) = if extent >= 1.0 {
            (start + 0.5, start + extent - 0.5)
        } else {
            (start + extent / 2.0, start + extent / 2.0)
        };
        (low as f32 / whole, high as f32 / whole)
    };
    let (min_u, max_u) = limits(f64::from(source.x), f64::from(source.width), texture_width);
    let (min_v, max_v) = limits(
        f64::from(source.y),
        f64::from(source.height),
        texture_height,
    );
    Some([
        source.x as f32 / texture_width,
        source.y as f32 / texture_height,
        source.width as f32 / texture_width,
        source.height as f32 / texture_height,
        dest.x as f32,
        dest.y as f32,
        dest.width as f32,
        dest.height as f32,
        target.width as f32,
        target.height as f32,
        radius as f32,
        border as f32,
        border_color[0],
        border_color[1],
        border_color[2],
        border_color[3],
        background[0],
        background[1],
        background[2],
        background[3],
        min_u,
        min_v,
        max_u,
        max_v,
    ])
}

/// Whether a picture drawn with `style` covers its whole rectangle with
/// opaque pixels, so the system may skip blending it.
pub fn is_opaque(style: &OverlayStyle) -> bool {
    style.corner_radius == 0
        && style.background.a == u8::MAX
        && (style.border_width == 0 || style.border_color.a == u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Color;
    use crate::view::ContentFit;

    #[test]
    fn a_bare_stretched_picture_fills_the_target() {
        let view = ViewSpec {
            fit: ContentFit::Stretch,
            ..ViewSpec::default()
        };
        let constants = draw_constants(
            Size::new(200, 100),
            Rect::new(50, 0, 100, 100),
            Size::new(400, 300),
            &view,
            &OverlayStyle::default(),
            100,
        )
        .expect("constants");
        assert_eq!(constants[..4], [0.25, 0.0, 0.5, 1.0]);
        assert_eq!(constants[4..8], [0.0, 0.0, 400.0, 300.0]);
        assert_eq!(constants[8..12], [400.0, 300.0, 0.0, 0.0]);
        // Half a texel inside the part shown: 50.5 to 149.5 of 200 across,
        // 0.5 to 99.5 of 100 down.
        assert_eq!(constants[20..24], [0.2525, 0.005, 0.7475, 0.995]);
    }

    #[test]
    fn lengths_follow_the_monitor_scale_and_never_pass_half_the_picture() {
        let style = OverlayStyle {
            corner_radius: 12,
            border_width: 2,
            border_color: Color::rgba(255, 0, 0, 255),
            ..OverlayStyle::default()
        };
        let draw = |target: Size, scale| {
            draw_constants(
                Size::new(64, 64),
                Rect::new(0, 0, 64, 64),
                target,
                &ViewSpec::default(),
                &style,
                scale,
            )
            .expect("constants")
        };
        let twice = draw(Size::new(400, 300), 200);
        assert_eq!(twice[10..12], [24.0, 4.0]);
        assert_eq!(twice[12..16], [1.0, 0.0, 0.0, 1.0]);
        let tiny = draw(Size::new(40, 20), 200);
        assert_eq!(tiny[10..12], [10.0, 4.0]);
    }

    #[test]
    fn nothing_is_drawn_without_a_source_or_a_target() {
        let draw = |texture: Size, shown: Rect, target: Size| {
            draw_constants(
                texture,
                shown,
                target,
                &ViewSpec::default(),
                &OverlayStyle::default(),
                100,
            )
        };
        let whole = Rect::new(0, 0, 8, 8);
        assert!(draw(Size::new(0, 8), whole, Size::new(8, 8)).is_none());
        assert!(draw(Size::new(8, 8), Rect::new(0, 0, 0, 8), Size::new(8, 8)).is_none());
        assert!(draw(Size::new(8, 8), whole, Size::new(8, 0)).is_none());
    }

    #[test]
    fn only_a_square_picture_on_a_solid_ground_is_opaque() {
        let bare = OverlayStyle::default();
        assert!(is_opaque(&bare));
        assert!(!is_opaque(&OverlayStyle {
            corner_radius: 1,
            ..bare
        }));
        assert!(!is_opaque(&OverlayStyle {
            background: Color::rgba(0, 0, 0, 128),
            ..bare
        }));
        assert!(!is_opaque(&OverlayStyle {
            border_width: 2,
            border_color: Color::rgba(0, 0, 0, 128),
            ..bare
        }));
    }
}
