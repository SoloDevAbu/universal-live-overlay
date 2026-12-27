//! The overlay window and the object that puts frames into it.

use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFloatingWindowLevel, NSNormalWindowLevel, NSPanel, NSWindow,
    NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_metal::{
    MTLClearColor, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLDrawable,
    MTLLoadAction, MTLRenderPassDescriptor, MTLStoreAction,
};
use objc2_quartz_core::{
    CAAutoresizingMask, CALayer, CAMetalDrawable, CAMetalLayer, CATransaction,
};
use ulo_core::Size;
use ulo_core::engine::OverlayStyle;
use ulo_core::look::is_opaque;

use crate::MacError;
use crate::desktop::PointRect;
use crate::frame::{Frame, host_time_now};
use crate::gpu::{GpuContext, PIXEL_FORMAT};
use crate::pointer::OverlayView;
use crate::renderer::{DrawParams, Renderer, read_pixels};
use crate::stats::PresenterStats;

/// Frames that may be on their way through the GPU at once. A frame arriving
/// while this many are unfinished is dropped instead of queued, so a slow
/// display never builds up latency or blocks the capture thread.
const MAX_FRAMES_IN_FLIGHT: usize = 2;

/// How long closing an overlay waits for frames still on the GPU.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// A wait for a drawable longer than this means the system has stopped
/// recycling them (the overlay is covered, or its display is asleep).
const SLOW_DRAWABLE: Duration = Duration::from_millis(100);

/// After such a wait, frames are skipped for this long before trying again.
const STALL_BACKOFF: Duration = Duration::from_millis(500);

/// State shared between a panel and its presenters, which live on other threads.
#[derive(Debug)]
struct Shared {
    /// Frames submitted to the GPU and not yet finished.
    in_flight: AtomicUsize,
    /// Presenters currently between taking a drawable and submitting it.
    presenting: AtomicUsize,
    /// Set by `show` and `hide`. Nothing is drawn for a hidden overlay.
    visible: AtomicBool,
    /// Set once the panel is closing. Nothing is drawn after that.
    closed: AtomicBool,
}

/// Where and how an overlay window is created. Positions and sizes are in
/// points in AppKit screen coordinates (origin at the bottom left of the
/// primary display).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayOptions {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Float above normal windows.
    pub always_on_top: bool,
    /// Let mouse events pass through to whatever is underneath.
    pub click_through: bool,
    /// 0.0 (invisible) to 1.0 (opaque), applied by the window server.
    pub opacity: f64,
    /// Allow [`OverlayPresenter::present_and_read_back`]. Costs the display
    /// system an optimisation, so it is for tests and diagnostics only.
    pub readable: bool,
}

impl Default for OverlayOptions {
    fn default() -> Self {
        Self {
            x: 100.0,
            y: 100.0,
            width: 480.0,
            height: 270.0,
            always_on_top: true,
            click_through: false,
            opacity: 1.0,
            readable: false,
        }
    }
}

/// Puts a window at `points` (AppKit points) with a picture of
/// `pixel_size`. `metal` is the layer of that window the picture is drawn
/// into. The one place that moves an overlay window, whether a description
/// or the user's hand asks for it.
pub(crate) fn place_window(
    window: &NSWindow,
    metal: &CAMetalLayer,
    points: PointRect,
    pixel_size: Size,
) {
    if !(points.width >= 1.0 && points.height >= 1.0) || pixel_size.is_empty() {
        return;
    }
    window.setFrame_display(
        CGRect::new(
            CGPoint::new(points.x, points.y),
            CGSize::new(points.width, points.height),
        ),
        true,
    );
    // Without the transaction the layer would glide to its new size.
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    metal.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(points.width, points.height),
    ));
    if pixel_size != drawable_size(metal) {
        metal.setContentsScale(f64::from(pixel_size.width) / points.width);
        metal.setDrawableSize(CGSize::new(
            f64::from(pixel_size.width),
            f64::from(pixel_size.height),
        ));
    }
    CATransaction::commit();
}

fn drawable_size(metal: &CAMetalLayer) -> Size {
    let size = metal.drawableSize();
    Size::new(
        size.width.round().max(0.0) as u32,
        size.height.round().max(0.0) as u32,
    )
}

/// A borderless, non-activating panel whose content is a Metal layer.
///
/// A panel rather than a window, so showing or clicking an overlay never
/// takes keyboard focus away from the application the user is working in.
/// Main thread only, like all of AppKit. Frames are delivered through the
/// [`OverlayPresenter`], which may live on any thread.
pub struct OverlayPanel {
    panel: Retained<NSPanel>,
    layer: Retained<CAMetalLayer>,
    view: Retained<OverlayView>,
    gpu: Arc<GpuContext>,
    stats: Arc<PresenterStats>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for OverlayPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayPanel")
            .field("pixel_size", &self.pixel_size())
            .finish_non_exhaustive()
    }
}

impl OverlayPanel {
    pub fn new(
        mtm: MainThreadMarker,
        gpu: Arc<GpuContext>,
        options: &OverlayOptions,
    ) -> Result<Self, MacError> {
        // AppKit hands out temporary objects while a window is built. Release
        // them here instead of whenever the caller's pool happens to drain.
        autoreleasepool(|_| Self::build(mtm, gpu, options))
    }

    fn build(
        mtm: MainThreadMarker,
        gpu: Arc<GpuContext>,
        options: &OverlayOptions,
    ) -> Result<Self, MacError> {
        if !(options.width >= 1.0 && options.height >= 1.0) {
            return Err(MacError::EmptySize);
        }
        let content_rect = CGRect::new(
            CGPoint::new(options.x, options.y),
            CGSize::new(options.width, options.height),
        );
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            content_rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        // The Rust side owns the panel. Without this AppKit would release it
        // a second time when it is closed.
        // SAFETY: called on the main thread on a panel we own.
        unsafe { panel.setReleasedWhenClosed(false) };
        if options.always_on_top {
            panel.setLevel(NSFloatingWindowLevel);
        }
        panel.setFloatingPanel(options.always_on_top);
        panel.setHidesOnDeactivate(false);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setAlphaValue(options.opacity.clamp(0.0, 1.0));
        panel.setIgnoresMouseEvents(options.click_through);
        // Visible on every Space and next to full-screen applications.
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );

        // Retina: the layer is sized in pixels, the window in points.
        let scale = panel.backingScaleFactor().max(1.0);
        let pixel_size = Size::new(
            (options.width * scale).round() as u32,
            (options.height * scale).round() as u32,
        );
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&gpu.device));
        layer.setPixelFormat(PIXEL_FORMAT);
        layer.setFramebufferOnly(!options.readable);
        layer.setOpaque(true);
        layer.setContentsScale(scale);
        layer.setDrawableSize(CGSize::new(
            f64::from(pixel_size.width),
            f64::from(pixel_size.height),
        ));
        // Frames are shown as they arrive instead of being tied to Core
        // Animation transactions on the main thread.
        layer.setPresentsWithTransaction(false);

        let bounds = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(options.width, options.height),
        );
        layer.setFrame(bounds);
        layer.setAutoresizingMask(
            CAAutoresizingMask::LayerWidthSizable | CAAutoresizingMask::LayerHeightSizable,
        );
        // The floating controls: a small picture above the overlay's own,
        // hidden until the pointer rests on the overlay.
        let controls = CALayer::new();
        controls.setHidden(true);
        controls.setZPosition(1.0);
        let root = CALayer::new();
        root.addSublayer(&layer);
        root.addSublayer(&controls);

        let view = OverlayView::new(mtm, bounds, layer.clone(), controls);
        // Layer first, then wantsLayer: that makes the view host our layers
        // instead of creating its own.
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        panel.setContentView(Some(&view));

        Ok(Self {
            panel,
            layer,
            view,
            gpu,
            stats: Arc::new(PresenterStats::default()),
            shared: Arc::new(Shared {
                in_flight: AtomicUsize::new(0),
                presenting: AtomicUsize::new(0),
                visible: AtomicBool::new(false),
                closed: AtomicBool::new(false),
            }),
        })
    }

    /// Shows the overlay without activating the application.
    pub fn show(&self) {
        self.panel.orderFrontRegardless();
        self.shared.visible.store(true, Ordering::Release);
    }

    /// Hides the overlay. Frames presented while it is hidden are skipped
    /// before any GPU work is done.
    pub fn hide(&self) {
        self.shared.visible.store(false, Ordering::Release);
        self.panel.orderOut(None);
    }

    pub fn is_visible(&self) -> bool {
        self.panel.isVisible()
    }

    pub fn set_click_through(&self, click_through: bool) {
        self.panel.setIgnoresMouseEvents(click_through);
    }

    pub fn set_opacity(&self, opacity: f64) {
        self.panel.setAlphaValue(opacity.clamp(0.0, 1.0));
    }

    /// Floats the overlay above normal windows, or lets it take its place
    /// among them.
    pub fn set_always_on_top(&self, always_on_top: bool) {
        self.panel.setLevel(if always_on_top {
            NSFloatingWindowLevel
        } else {
            NSNormalWindowLevel
        });
        self.panel.setFloatingPanel(always_on_top);
    }

    /// Asks the system to leave the overlay out of other applications'
    /// screen captures. Since macOS 15 ScreenCaptureKit ignores the request;
    /// older capture interfaces still honour it.
    pub fn set_excluded_from_capture(&self, excluded: bool) {
        self.panel.setSharingType(if excluded {
            NSWindowSharingType::None
        } else {
            NSWindowSharingType::ReadOnly
        });
    }

    /// Moves and resizes the overlay. The rectangle is in AppKit points;
    /// `pixel_size` is the size of the drawable area that goes with it.
    pub fn set_frame(&self, x: f64, y: f64, width: f64, height: f64, pixel_size: Size) {
        let points = PointRect {
            x,
            y,
            width,
            height,
        };
        place_window(&self.panel, &self.layer, points, pixel_size);
        if self.panel.hasShadow() {
            self.panel.invalidateShadow();
        }
    }

    /// Gives the window what of an overlay's style the window server draws
    /// or has to know: the shadow, and whether the picture has transparent
    /// parts (round corners, a see-through background). Corners, border and
    /// background themselves are drawn with each frame.
    pub fn set_style(&self, style: &OverlayStyle) {
        self.layer.setOpaque(is_opaque(style));
        self.panel.setHasShadow(style.shadow);
        if style.shadow {
            self.panel.invalidateShadow();
        }
    }

    /// The view that takes the overlay's mouse events.
    pub(crate) fn view(&self) -> &OverlayView {
        &self.view
    }

    /// 0.0 to 1.0, as the window server applies it.
    pub fn opacity(&self) -> f64 {
        self.panel.alphaValue()
    }

    pub fn is_click_through(&self) -> bool {
        self.panel.ignoresMouseEvents()
    }

    pub fn is_always_on_top(&self) -> bool {
        self.panel.level() == NSFloatingWindowLevel
    }

    pub fn is_excluded_from_capture(&self) -> bool {
        self.panel.sharingType() == NSWindowSharingType::None
    }

    pub fn has_shadow(&self) -> bool {
        self.panel.hasShadow()
    }

    /// Whether the picture is declared free of transparent parts.
    pub fn is_opaque(&self) -> bool {
        self.layer.isOpaque()
    }

    /// Position and size in AppKit points.
    pub fn frame(&self) -> (f64, f64, f64, f64) {
        let frame = self.panel.frame();
        (
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        )
    }

    /// Waits, for a bounded time, until no frame for this overlay is on its
    /// way through the GPU. Returns whether that was reached.
    pub fn settle(&self) -> bool {
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        loop {
            if self.shared.presenting.load(Ordering::SeqCst) == 0
                && self.shared.in_flight.load(Ordering::SeqCst) == 0
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Size of the drawable area in pixels.
    pub fn pixel_size(&self) -> Size {
        drawable_size(&self.layer)
    }

    /// The window server's number for this window. Capture uses it to keep
    /// overlays out of their own source.
    pub fn window_number(&self) -> isize {
        self.panel.windowNumber()
    }

    pub fn stats(&self) -> &Arc<PresenterStats> {
        &self.stats
    }

    /// Creates the object that draws frames into this overlay. It can be
    /// moved to the thread that delivers frames. Use one presenter per
    /// overlay at a time.
    pub fn presenter(&self) -> OverlayPresenter {
        OverlayPresenter {
            layer: LayerHandle(self.layer.clone()),
            renderer: Renderer::new(self.gpu.clone()),
            stats: self.stats.clone(),
            shared: self.shared.clone(),
            params: DrawParams::default(),
            retry_after: None,
        }
    }
}

impl Drop for OverlayPanel {
    fn drop(&mut self) {
        // Stop presenters first, then let the GPU finish what is under way.
        // Closing a window while frames for it are still in flight leaves
        // their drawables and source surfaces allocated. The wait is bounded
        // so a stuck GPU cannot freeze the main thread.
        self.shared.closed.store(true, Ordering::SeqCst);
        self.settle();
        autoreleasepool(|_| {
            self.view.retire();
            self.panel.orderOut(None);
            self.panel.setContentView(None);
            self.panel.close();
        });
    }
}

struct LayerHandle(Retained<CAMetalLayer>);

// SAFETY: the presenter only calls `nextDrawable` on the layer, which Apple
// documents as callable from any thread; it is how every Metal application
// renders from a display-link or capture thread. All other layer state is
// configured on the main thread before the handle is created.
unsafe impl Send for LayerHandle {}

/// What happened to a frame given to [`OverlayPresenter::present`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentOutcome {
    /// Handed to the GPU and scheduled for display.
    Presented,
    /// Skipped because earlier frames are still being drawn.
    DroppedBusy,
    /// Skipped because the layer had no free drawable, for example while the
    /// overlay is hidden, or because the overlay is closing.
    DroppedNoDrawable,
    Failed(MacError),
}

/// Draws frames into one overlay. Lives on the thread that delivers frames.
pub struct OverlayPresenter {
    layer: LayerHandle,
    renderer: Renderer,
    stats: Arc<PresenterStats>,
    shared: Arc<Shared>,
    params: DrawParams,
    /// Set after the system was slow to hand out a drawable.
    retry_after: Option<Instant>,
}

impl std::fmt::Debug for OverlayPresenter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayPresenter")
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}

impl OverlayPresenter {
    pub fn set_params(&mut self, params: DrawParams) {
        self.params = params;
    }

    pub fn stats(&self) -> &Arc<PresenterStats> {
        &self.stats
    }

    /// Replaces what the overlay shows with an empty, black picture, so a
    /// window that is used again shows nothing of its earlier content. Waits
    /// a bounded time for frames still on the GPU, and up to a second for a
    /// drawable, so it belongs on the overlay's drawing thread, not on the
    /// main thread. Returns `false` when the overlay could not be emptied;
    /// the old picture is then still in the layer.
    pub fn present_blank(&mut self) -> bool {
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        while self.shared.in_flight.load(Ordering::SeqCst) > 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.shared.closed.load(Ordering::SeqCst) {
            return false;
        }
        self.retry_after = None;
        autoreleasepool(|_| {
            let Some(drawable) = self.layer.0.nextDrawable() else {
                return false;
            };
            let Some(commands) = self.renderer.gpu().queue.commandBuffer() else {
                return false;
            };
            let pass = MTLRenderPassDescriptor::new();
            // SAFETY: index 0 is always a valid colour attachment slot.
            let attachment = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
            attachment.setTexture(Some(&drawable.texture()));
            attachment.setLoadAction(MTLLoadAction::Clear);
            attachment.setStoreAction(MTLStoreAction::Store);
            attachment.setClearColor(MTLClearColor {
                red: 0.0,
                green: 0.0,
                blue: 0.0,
                alpha: 1.0,
            });
            let Some(encoder) = commands.renderCommandEncoderWithDescriptor(&pass) else {
                return false;
            };
            encoder.endEncoding();
            let drawable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
            commands.presentDrawable(drawable);
            commands.commit();
            commands.waitUntilScheduled();
            true
        })
    }

    /// Lets go of the source surfaces remembered from the frames drawn so
    /// far. Call it when the overlay stops showing a source.
    pub fn forget_source(&mut self) {
        self.renderer.clear_cache();
        self.retry_after = None;
    }

    /// Draws `frame` and schedules it for display.
    ///
    /// Does not wait for the GPU, and skips the frame at once when the
    /// overlay is hidden, closing or still busy with earlier frames. The one
    /// wait that cannot be avoided is for a free drawable: when the system
    /// stops recycling them (a covered window, a sleeping display) a single
    /// call can wait up to a second, after which frames are skipped for a
    /// while instead of waiting again.
    pub fn present(&mut self, frame: &Frame) -> PresentOutcome {
        self.stats.frame_received();
        let outcome = self.present_inner(frame);
        match &outcome {
            PresentOutcome::Presented => {}
            PresentOutcome::Failed(_) => self.stats.frame_failed(),
            _ => self.stats.frame_dropped(),
        }
        outcome
    }

    fn present_inner(&mut self, frame: &Frame) -> PresentOutcome {
        if !self.shared.visible.load(Ordering::Acquire) {
            return PresentOutcome::DroppedNoDrawable;
        }
        if self.shared.in_flight.load(Ordering::Acquire) >= MAX_FRAMES_IN_FLIGHT {
            return PresentOutcome::DroppedBusy;
        }
        if self.retry_after.is_some_and(|at| Instant::now() < at) {
            return PresentOutcome::DroppedNoDrawable;
        }
        self.retry_after = None;

        // Announce the attempt before checking `closed`: a closing panel sets
        // the flag and then waits for this counter, so it either sees this
        // attempt or this attempt sees the flag.
        let shared = self.shared.clone();
        shared.presenting.fetch_add(1, Ordering::SeqCst);
        let outcome = if shared.closed.load(Ordering::SeqCst) {
            PresentOutcome::DroppedNoDrawable
        } else {
            let asked = Instant::now();
            // Drawables are autoreleased, and capture threads have no pool of their own.
            autoreleasepool(|_| {
                let drawable = self.layer.0.nextDrawable();
                let waited = asked.elapsed();
                self.stats.drawable_waited(waited.as_secs_f64());
                if drawable.is_none() || waited > SLOW_DRAWABLE {
                    self.retry_after = Some(Instant::now() + STALL_BACKOFF);
                }
                match drawable {
                    None => PresentOutcome::DroppedNoDrawable,
                    Some(drawable) => match self.submit(frame, &drawable) {
                        Ok(()) => PresentOutcome::Presented,
                        Err(error) => PresentOutcome::Failed(error),
                    },
                }
            })
        };
        shared.presenting.fetch_sub(1, Ordering::SeqCst);
        outcome
    }

    fn submit(
        &mut self,
        frame: &Frame,
        drawable: &ProtocolObject<dyn CAMetalDrawable>,
    ) -> Result<(), MacError> {
        let commands = self
            .renderer
            .gpu()
            .queue
            .commandBuffer()
            .ok_or_else(|| MacError::Metal("could not create a command buffer".to_owned()))?;
        self.renderer
            .encode(&commands, frame, &drawable.texture(), &self.params)?;

        let captured_at = frame.host_time();
        let stats = self.stats.clone();
        let on_screen = RcBlock::new(move |drawable: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            // SAFETY: Metal passes a valid drawable for the duration of the call.
            let presented_at = unsafe { drawable.as_ref() }.presentedTime();
            stats.drawable_released();
            // Zero means the system did not show this drawable.
            if presented_at > 0.0 {
                stats.frame_on_screen(captured_at, presented_at);
            }
        });
        let drawable: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(drawable);
        // SAFETY: Metal copies the block; it captures only thread-safe data.
        unsafe { drawable.addPresentedHandler(RcBlock::as_ptr(&on_screen)) };
        commands.presentDrawable(drawable);

        let stats = self.stats.clone();
        let shared = self.shared.clone();
        // The frame travels with the command buffer, so its surface stays
        // marked "in use" until the GPU has finished reading it.
        let frame = frame.clone();
        let completed = RcBlock::new(
            move |commands: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                shared.in_flight.fetch_sub(1, Ordering::AcqRel);
                // SAFETY: Metal passes a valid command buffer for the duration of the call.
                let commands = unsafe { commands.as_ref() };
                if commands.error().is_some() {
                    stats.frame_failed();
                    return;
                }
                let gpu_end = commands.GPUEndTime();
                let completed_at = if gpu_end > 0.0 {
                    gpu_end
                } else {
                    host_time_now()
                };
                stats.frame_completed(frame.host_time(), completed_at);
            },
        );
        self.shared.in_flight.fetch_add(1, Ordering::AcqRel);
        // SAFETY: as above.
        unsafe { commands.addCompletedHandler(RcBlock::as_ptr(&completed)) };
        commands.commit();
        Ok(())
    }

    /// Draws `frame` into the overlay's next drawable, waits for the GPU and
    /// returns the drawable's pixels as tightly packed BGRA rows. Needs
    /// [`OverlayOptions::readable`]. For tests and diagnostics.
    pub fn present_and_read_back(&mut self, frame: &Frame) -> Result<Vec<u8>, MacError> {
        if self.layer.0.framebufferOnly() {
            return Err(MacError::Metal(
                "the overlay was not created readable".to_owned(),
            ));
        }
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(MacError::SourceUnavailable);
        }
        autoreleasepool(|_| {
            let drawable = self
                .layer
                .0
                .nextDrawable()
                .ok_or(MacError::Timeout("a drawable"))?;
            let commands =
                self.renderer.gpu().queue.commandBuffer().ok_or_else(|| {
                    MacError::Metal("could not create a command buffer".to_owned())
                })?;
            let texture = drawable.texture();
            self.renderer
                .encode(&commands, frame, &texture, &self.params)?;
            commands.commit();
            commands.waitUntilCompleted();
            if let Some(error) = commands.error() {
                return Err(MacError::metal("rendering failed", &error));
            }
            let pixels = read_pixels(&texture)?;
            drawable.present();
            Ok(pixels)
        })
    }
}
