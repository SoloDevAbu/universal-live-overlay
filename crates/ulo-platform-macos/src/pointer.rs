//! What the user does to an overlay with the pointer: moving it, resizing
//! it and pressing its floating controls.
//!
//! The overlay's content view takes the mouse events itself. AppKit's own
//! window dragging is not used: it knows nothing of snapping, of the aspect
//! lock or of displays with different scales. The arithmetic is the shared
//! one of `ulo_core::interact`; this file only feeds it and moves the
//! window. Everything here runs on the main thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSCursor, NSEvent, NSEventModifierFlags, NSResponder, NSScreen, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGEvent, CGEventField,
    CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSNumber, NSObject, NSString};
use objc2_quartz_core::{CALayer, CAMetalLayer, CATransaction};
use ulo_core::controls::{ControlImage, ControlLayout, OverlayControl, paint};
use ulo_core::engine::{BackendEvent, EventSink, OverlayId, SurfaceSpec};
use ulo_core::forward::{
    Forwarder, InputTarget, Interaction, PointerButton, SourceInput, SourceMap,
};
use ulo_core::interact::{Drag, DragOptions, GRIP_WIDTH, Grip, ReportedFrames, grip_at, scaled};
use ulo_core::{Point, Rect};

use crate::backend::HubLink;
use crate::desktop::{Desktop, PointRect};
use crate::hub::{SharedView, lock};
use crate::input::{keys_of, window_hit};
use crate::overlay::place_window;
use crate::watch::desktop_is_settling;

/// How long the arrangement of the displays is trusted while the pointer
/// only hovers. A drag reads it afresh when it begins.
const DESKTOP_MAX_AGE: Duration = Duration::from_secs(1);

/// What the pointer does. Positions come with it, in desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerAction {
    /// A button goes down, for the `clicks`th time in a row.
    Down { button: PointerButton, clicks: u8 },
    /// The pointer moves, with the button up or down.
    Move,
    /// The button comes up.
    Up { button: PointerButton },
    /// The wheel turns, or fingers move on the trackpad. In the system's
    /// pixels, positive towards the top and the left.
    Scroll { x: i32, y: i32 },
    /// The pointer leaves the overlay.
    Leave,
}

/// The keys held when the pointer did something. The main thread can be
/// behind, and by the time it acts on the event they may be up again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DragKeys {
    /// Option: do not snap. On an interactive overlay it also makes the
    /// picture the overlay's own again, to move it by.
    pub no_snap: bool,
    /// Shift: resize as if the aspect lock were the other way round.
    pub flip_aspect_lock: bool,
    /// The keys a source is told of, see [`InputTarget::keys`].
    pub held: u64,
}

/// Where the visible overlays of one backend are, in desktop pixels, so a
/// dragged overlay can snap to the others.
#[derive(Debug, Default)]
pub(crate) struct Places(Mutex<HashMap<u64, (Rect, bool)>>);

impl Places {
    fn set(&self, key: u64, frame: Rect, visible: bool) {
        lock(&self.0).insert(key, (frame, visible));
    }

    fn remove(&self, key: u64) {
        lock(&self.0).remove(&key);
    }

    /// The frames of the visible overlays other than `key`.
    fn others(&self, key: u64) -> Vec<Rect> {
        lock(&self.0)
            .iter()
            .filter(|(other, (_, visible))| **other != key && *visible)
            .map(|(_, (frame, _))| *frame)
            .collect()
    }
}

/// What a window needs to act for the overlay it currently shows.
pub(crate) struct Binding {
    pub overlay: OverlayId,
    /// Names the surface, see `MacSurface`.
    pub key: u64,
    pub events: EventSink,
    pub places: Arc<Places>,
    /// Which part of the source is where on the overlay.
    pub view: SharedView,
    /// The session the overlay shows, if any.
    pub hub: HubLink,
    pub forwarder: Arc<Mutex<Forwarder>>,
    /// Asks for the overlay's picture to be drawn again, after its size
    /// changed under a source that may be standing still. Never waits.
    pub redraw: Arc<dyn Fn() + Send + Sync>,
}

/// The parts of an overlay's description that decide how it answers the
/// pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Manner {
    pub visible: bool,
    pub click_through: bool,
    pub snap: bool,
    pub snap_distance: u8,
    pub aspect_locked: bool,
    pub show_controls: bool,
    pub frozen: bool,
    pub interactive: bool,
    /// The source did not take the last input.
    pub input_refused: bool,
}

impl Manner {
    /// Whether the pointer goes through to the source. While the picture
    /// stands still the user cannot see what a click would hit, so a frozen
    /// overlay does not let it.
    fn forwards_input(&self) -> bool {
        self.interactive && self.visible && !self.frozen && !self.click_through
    }

    pub(crate) fn of(spec: &SurfaceSpec) -> Self {
        Self {
            visible: spec.visible,
            click_through: spec.click_through,
            snap: spec.snap,
            snap_distance: spec.snap_distance,
            aspect_locked: spec.aspect_locked,
            show_controls: spec.show_controls,
            frozen: spec.frozen,
            interactive: spec.interactive,
            input_refused: spec.input_refused,
        }
    }
}

/// What the pointer is doing to an overlay right now, for tests and
/// diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointerStatus {
    /// Where the window is, in desktop pixels.
    pub placed: Rect,
    pub dragging: bool,
    pub controls_shown: bool,
}

struct Dragging {
    drag: Drag,
    /// The displays as they were when the drag began.
    desktop: Desktop,
}

/// The controls that are on screen: their layout, whether they show the
/// overlay as frozen, and the control under the pointer.
type ShownControls = (ControlLayout, bool, Option<OverlayControl>);

#[derive(Default)]
struct Hands {
    binding: Option<Binding>,
    manner: Manner,
    /// Where the window is, in desktop pixels.
    placed: Rect,
    /// Scale of the display the window is on.
    scale_percent: u32,
    dragging: Option<Dragging>,
    /// The control the button went down on.
    pressed: Option<OverlayControl>,
    /// Buttons the user still holds although their press, which went through
    /// to the source, was ended. AppKit goes on telling of that pointer
    /// wherever it is, and it is nobody's until they come up.
    cut_short: Vec<PointerButton>,
    hover: bool,
    /// What the source knows of the pointer.
    interaction: Interaction,
    /// The source it knows it from. Set with the first input it was given.
    given_to: Option<InputTarget>,
    /// Whether the pointer rests on a place where a press is the source's.
    on_source: bool,
    hot: Option<OverlayControl>,
    shown: Option<ShownControls>,
    /// The frames reported with `SurfaceMoved` whose answer is still to
    /// come. The engine answers each report with a description that has
    /// the reported frame.
    reported: ReportedFrames,
    desktop: Option<(Instant, Desktop)>,
}

pub(crate) struct ViewState {
    /// The layer the picture is drawn into.
    metal: Retained<CAMetalLayer>,
    /// The layer of the floating controls, above the picture.
    controls: Retained<CALayer>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
    hands: RefCell<Hands>,
}

define_class!(
    // SAFETY:
    // - `NSView` may be subclassed, and none of the overridden methods has
    //   requirements beyond those of the methods themselves.
    // - The class is main-thread-only, like its superclass.
    // - `ViewState` does not implement `Drop`.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ULOOverlayView"]
    #[ivars = ViewState]
    pub(crate) struct OverlayView;

    impl OverlayView {
        /// A click on an overlay acts at once, also while another
        /// application is in front, which is always the case.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event, Some(PointerButton::Left));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.event(PointerAction::Move, event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.release(event, Some(PointerButton::Left));
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.press(event, Some(PointerButton::Right));
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.event(PointerAction::Move, event);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.release(event, Some(PointerButton::Right));
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.press(event, other_button(event));
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.event(PointerAction::Move, event);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.release(event, other_button(event));
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.scroll(event);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            // Sent only while no button is down, so any release that was not
            // told of, for example while the overlay was hidden, has happened.
            if let Ok(mut hands) = self.ivars().hands.try_borrow_mut() {
                hands.cut_short.clear();
            }
            self.event(PointerAction::Move, event);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.event(PointerAction::Move, event);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            self.event(PointerAction::Leave, event);
        }
    }
);

impl OverlayView {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        frame: CGRect,
        metal: Retained<CAMetalLayer>,
        controls: Retained<CALayer>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ViewState {
            metal,
            controls,
            tracking: RefCell::new(None),
            hands: RefCell::new(Hands::default()),
        });
        // SAFETY: `initWithFrame:` is the designated initialiser of the
        // superclass, called once on the freshly allocated object.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        // The whole view, whatever its size becomes, and also while
        // another application is active.
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the owner is the view itself, which implements the mouse
        // methods the options ask for, and no user info is passed.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0)),
                options,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        *this.ivars().tracking.borrow_mut() = Some(area);
        this
    }

    /// Lets go of what would keep the view alive past its window.
    pub(crate) fn retire(&self) {
        self.unbind();
        if let Some(area) = self.ivars().tracking.borrow_mut().take() {
            self.removeTrackingArea(&area);
        }
    }

    /// Makes the window act for an overlay. Whatever an earlier overlay
    /// left in the window's pointer state is gone.
    pub(crate) fn bind(&self, binding: Binding) {
        self.unbind();
        if let Ok(mut hands) = self.ivars().hands.try_borrow_mut() {
            hands.binding = Some(binding);
        }
    }

    /// Ends the window's work for its overlay: no drag, no controls, and
    /// no place among the overlays others snap to.
    pub(crate) fn unbind(&self) {
        let Ok(mut hands) = self.ivars().hands.try_borrow_mut() else {
            return;
        };
        interrupt(&mut hands);
        if let Some(binding) = &hands.binding {
            lock(&binding.forwarder).forget(binding.overlay);
            binding.places.remove(binding.key);
        }
        *hands = Hands::default();
        self.show_controls(&mut hands);
    }

    /// Whether a description's new frame is to be applied to the window.
    /// It is not when it is the engine's answer to a move the user just
    /// made: the window is there already, or the user has taken hold of it
    /// again and is moving on from there.
    pub(crate) fn takes_frame(&self, frame: Rect) -> bool {
        let Ok(mut hands) = self.ivars().hands.try_borrow_mut() else {
            return true;
        };
        if hands.reported.answers(frame) {
            return false;
        }
        // A frame from elsewhere; what is still on its way answers
        // reports that no longer count.
        hands.reported.clear();
        true
    }

    /// Takes over an overlay's description. `placed` is the window's frame
    /// when the description moved it.
    pub(crate) fn configure(&self, manner: Manner, placed: Option<Rect>, scale_percent: u32) {
        let Ok(mut hands) = self.ivars().hands.try_borrow_mut() else {
            return;
        };
        let hands = &mut *hands;
        let unreachable = !manner.visible || manner.click_through;
        // A frame that comes from elsewhere ends a drag: two hands cannot
        // both place the window.
        if placed.is_some() || unreachable {
            let dragging = hands.dragging.take();
            hands.pressed = None;
            // A drag that ends because the pointer no longer reaches the
            // overlay ends where the window is, like one the user lets go
            // of: the engine learns the new frame.
            if placed.is_none()
                && let Some(dragging) = dragging
                && hands.placed != dragging.drag.start_frame()
                && let Some(binding) = &hands.binding
            {
                hands.reported.report(hands.placed);
                binding.events.send(BackendEvent::SurfaceMoved {
                    overlay: binding.overlay,
                    frame: hands.placed,
                });
            }
        }
        if let Some(placed) = placed {
            // So does a press that goes through to the source: seen from the
            // new place, the pointer would jump there.
            let_go(hands);
            hands.placed = placed;
        }
        let before = std::mem::replace(&mut hands.manner, manner);
        hands.scale_percent = scale_percent;
        if !manner.forwards_input() {
            interrupt(hands);
            if before.forwards_input() {
                withdraw(hands);
            }
        }
        if unreachable {
            hands.hover = false;
            hands.hot = None;
        }
        if before.interactive
            && !manner.interactive
            && let Some(binding) = &hands.binding
        {
            lock(&binding.forwarder).forget(binding.overlay);
        }
        if hands.on_source && manner.input_refused != before.input_refused {
            // The pointer may rest where it is; its shape tells at once.
            show_forwarding_cursor(manner.input_refused);
        }
        if let Some(binding) = &hands.binding {
            binding
                .places
                .set(binding.key, hands.placed, manner.visible);
        }
        self.show_controls(hands);
    }

    /// Takes over the scale of the display the window is on, after the
    /// displays changed.
    pub(crate) fn set_scale(&self, scale_percent: u32) {
        let Ok(mut hands) = self.ivars().hands.try_borrow_mut() else {
            return;
        };
        // Read again with the next event of the pointer.
        hands.desktop = None;
        if hands.scale_percent != scale_percent {
            hands.scale_percent = scale_percent;
            self.show_controls(&mut hands);
        }
    }

    pub(crate) fn status(&self) -> Option<PointerStatus> {
        let hands = self.ivars().hands.try_borrow().ok()?;
        Some(PointerStatus {
            placed: hands.placed,
            dragging: hands.dragging.is_some(),
            controls_shown: hands.shown.is_some(),
        })
    }

    fn press(&self, event: &NSEvent, button: Option<PointerButton>) {
        if let Some(button) = button {
            let clicks = event.clickCount().clamp(1, 255) as u8;
            self.event(PointerAction::Down { button, clicks }, event);
        }
    }

    fn release(&self, event: &NSEvent, button: Option<PointerButton>) {
        if let Some(button) = button {
            self.event(PointerAction::Up { button }, event);
        }
    }

    fn scroll(&self, event: &NSEvent) {
        // The system has already worked out the pixels, for a wheel with
        // notches too, and which way is up for this user.
        let Some(scrolled) = event.CGEvent() else {
            return;
        };
        let pixels = |field| {
            CGEvent::integer_value_field(Some(&scrolled), field)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        };
        let action = PointerAction::Scroll {
            x: pixels(CGEventField::ScrollWheelEventPointDeltaAxis2),
            y: pixels(CGEventField::ScrollWheelEventPointDeltaAxis1),
        };
        self.event(action, event);
    }

    /// A mouse event from AppKit.
    fn event(&self, action: PointerAction, event: &NSEvent) {
        let flags = event.modifierFlags();
        let keys = DragKeys {
            no_snap: flags.contains(NSEventModifierFlags::Option),
            flip_aspect_lock: flags.contains(NSEventModifierFlags::Shift),
            held: keys_of(flags),
        };
        // A press and a release happened where the event says, which is
        // not where the pointer is by the time a busy main thread gets to
        // them. Moves follow the pointer as it is now.
        let happened_at = match action {
            PointerAction::Down { .. } | PointerAction::Up { .. } => self
                .window()
                .map(|window| window.convertPointToScreen(event.locationInWindow())),
            PointerAction::Move | PointerAction::Scroll { .. } | PointerAction::Leave => None,
        };
        // The window is not where it belongs, so there is nothing to grab,
        // and a click would not be for what the user aimed at.
        let aimed = matches!(
            action,
            PointerAction::Down { .. } | PointerAction::Scroll { .. }
        );
        if aimed && desktop_is_settling() {
            return;
        }
        let Some(at) = self.pointer(happened_at) else {
            return;
        };
        self.act(action, at, keys);
    }

    /// Where the pointer is, in desktop pixels, or where the event
    /// happened if `happened_at` (in AppKit's screen points) says so.
    fn pointer(&self, happened_at: Option<CGPoint>) -> Option<Point> {
        let mut hands = self.ivars().hands.try_borrow_mut().ok()?;
        let hands = &mut *hands;
        if let Some(dragging) = &hands.dragging {
            // The window moves under the pointer while it is dragged, so
            // an event's place in the window says nothing. The pointer
            // itself does.
            let location = NSEvent::mouseLocation();
            return Some(
                dragging
                    .desktop
                    .appkit_point_to_pixels(location.x, location.y),
            );
        }
        let stale = hands
            .desktop
            .as_ref()
            .is_none_or(|(read, _)| read.elapsed() > DESKTOP_MAX_AGE);
        if stale {
            hands.desktop = Some((Instant::now(), Desktop::current()));
        }
        let location = happened_at.unwrap_or_else(NSEvent::mouseLocation);
        let (_, desktop) = hands.desktop.as_ref()?;
        let at = desktop.appkit_point_to_pixels(location.x, location.y);
        // The system moves windows without asking when a display goes away
        // or the arrangement changes. The pointer is tested against where
        // the window really is, and the engine learns the new place.
        let real = self.window().map(|window| {
            let frame = window.frame();
            desktop.appkit_to_pixels(PointRect {
                x: frame.origin.x,
                y: frame.origin.y,
                width: frame.size.width,
                height: frame.size.height,
            })
        });
        if let Some(real) = real
            && displaced(real, hands.placed)
            && !desktop_is_settling()
        {
            // A press aimed at the old place would end up somewhere else.
            let_go(hands);
            hands.placed = real;
            if let Some(binding) = &hands.binding {
                binding.places.set(binding.key, real, hands.manner.visible);
                hands.reported.report(real);
                binding.events.send(BackendEvent::SurfaceMoved {
                    overlay: binding.overlay,
                    frame: real,
                });
            }
        }
        Some(at)
    }

    /// What the pointer does at `at`, a position in desktop pixels. Mouse
    /// events end up here, and so do tests, which have no mouse.
    pub(crate) fn act(&self, action: PointerAction, at: Point, keys: DragKeys) {
        let Ok(mut hands) = self.ivars().hands.try_borrow_mut() else {
            return;
        };
        let hands = &mut *hands;
        if hands.binding.is_none() || !hands.manner.visible || hands.manner.click_through {
            return;
        }
        match action {
            PointerAction::Down { button, clicks } => {
                let forwarded = forward_press(hands, at, keys, button, clicks);
                // This is a press of its own, whatever became of the last.
                hands.cut_short.retain(|cut| *cut != button);
                if !forwarded && button == PointerButton::Left {
                    self.down(hands, at);
                }
            }
            PointerAction::Move => {
                if !forward_held_move(hands, at, keys) {
                    self.moved(hands, at, keys);
                }
            }
            PointerAction::Up { button } => {
                let forwarded = forward_release(hands, at, keys, button);
                let cut_short = hands.cut_short.contains(&button);
                hands.cut_short.retain(|cut| *cut != button);
                if forwarded || cut_short {
                    let holds_overlay = hands.dragging.is_some() || hands.pressed.is_some();
                    if !hands.interaction.is_holding() && !holds_overlay {
                        // Nothing says that the pointer left while it was held.
                        hands.hover = hands.placed.contains(at);
                        if !hands.hover {
                            hands.hot = None;
                            pointer_left(hands);
                        }
                        self.show_controls(hands);
                    }
                } else if button == PointerButton::Left {
                    self.up(hands, at);
                }
            }
            PointerAction::Scroll { x, y } => forward_scroll(hands, at, keys, x, y),
            PointerAction::Leave => {
                pointer_left(hands);
                hands.hover = false;
                hands.hot = None;
                self.show_controls(hands);
            }
        }
    }

    fn down(&self, hands: &mut Hands, at: Point) {
        if hands.dragging.is_some() || hands.pressed.is_some() {
            return;
        }
        let local = local_point(hands.placed, at);
        if let Some((controls, ..)) = hands.shown {
            if let Some(control) = controls.control_at(local) {
                hands.pressed = Some(control);
                return;
            }
            // On an interactive overlay the bar is a place to move it by.
            if controls.is_on_bar(local) && !hands.manner.interactive {
                return;
            }
        }
        let Some(binding) = &hands.binding else {
            return;
        };
        // Snapping wants the part of each display that the menu bar and
        // the Dock leave free, which AppKit knows.
        let desktop = Desktop::current().with_work_areas(&work_areas(self.mtm()));
        let grip = grip_at(
            hands.placed.size(),
            local.x,
            local.y,
            scaled(GRIP_WIDTH, hands.scale_percent),
        );
        let others = binding.places.others(binding.key);
        let drag = Drag::begin(grip, hands.placed, at, desktop.layout(), others);
        hands.dragging = Some(Dragging { drag, desktop });
        // The overlay the user takes hold of comes to the front.
        if let Some(window) = self.window() {
            window.orderFrontRegardless();
        }
        show_cursor(grip, true);
        self.show_controls(hands);
    }

    fn moved(&self, hands: &mut Hands, at: Point, keys: DragKeys) {
        let holds_overlay = hands.dragging.is_some() || hands.pressed.is_some();
        if !hands.cut_short.is_empty() && !holds_overlay {
            // Wherever this is, it belongs to a press that is over.
            hands.hover = false;
            hands.hot = None;
            self.show_controls(hands);
            return;
        }
        hands.hover = true;
        if hands.pressed.is_some() {
            return;
        }
        if hands.dragging.is_none() {
            forward_hover(hands, at, keys);
        }
        let Some(dragging) = &hands.dragging else {
            let local = local_point(hands.placed, at);
            let controls = controls_layout(hands);
            hands.hot = controls.and_then(|controls| controls.control_at(local));
            let on_bar = controls.is_some_and(|controls| controls.is_on_bar(local));
            let grip = if on_bar {
                Grip::Move
            } else {
                grip_at(
                    hands.placed.size(),
                    local.x,
                    local.y,
                    scaled(GRIP_WIDTH, hands.scale_percent),
                )
            };
            if hands.on_source {
                show_forwarding_cursor(hands.manner.input_refused);
            } else {
                show_cursor(grip, false);
            }
            self.show_controls(hands);
            return;
        };
        let options = DragOptions {
            snap: (hands.manner.snap && !keys.no_snap).then_some(hands.manner.snap_distance),
            lock_aspect: hands.manner.aspect_locked != keys.flip_aspect_lock,
        };
        let frame = dragging
            .drag
            .frame_at(at, dragging.desktop.layout(), options);
        if frame == hands.placed {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let (points, _) = dragging.desktop.to_appkit(frame);
        place_window(&window, &self.ivars().metal, points, frame.size());
        let resized = frame.size() != hands.placed.size();
        hands.placed = frame;
        if let Some(binding) = &hands.binding {
            binding.places.set(binding.key, frame, true);
            if resized {
                // The picture is stretched until it is drawn at the new
                // size. A source that stands still sends nothing to draw.
                (binding.redraw)();
            }
        }
    }

    fn up(&self, hands: &mut Hands, at: Point) {
        if let Some(control) = hands.pressed.take() {
            // A press counts when the button comes up on the same control.
            let released_on = hands
                .shown
                .and_then(|(controls, ..)| controls.control_at(local_point(hands.placed, at)));
            if released_on == Some(control)
                && let Some(binding) = &hands.binding
            {
                binding.events.send(BackendEvent::ControlPressed {
                    overlay: binding.overlay,
                    control,
                });
            }
            return;
        }
        let Some(dragging) = hands.dragging.take() else {
            return;
        };
        // Nothing says that the pointer left while it was held.
        hands.hover = hands.placed.contains(at);
        if !hands.hover {
            hands.hot = None;
        }
        if hands.placed != dragging.drag.start_frame()
            && let Some(binding) = &hands.binding
        {
            // The engine's record follows. Its next description has this
            // frame, and the window is already there.
            hands.reported.report(hands.placed);
            binding.events.send(BackendEvent::SurfaceMoved {
                overlay: binding.overlay,
                frame: hands.placed,
            });
        }
        if let Some(window) = self.window()
            && window.hasShadow()
        {
            window.invalidateShadow();
        }
        show_cursor(Grip::Move, false);
        self.show_controls(hands);
    }

    /// Brings the floating controls in line with `hands`: on screen while
    /// the pointer rests on an overlay that has them, repainted when what
    /// they show changes.
    fn show_controls(&self, hands: &mut Hands) {
        let wanted = controls_layout(hands).map(|layout| (layout, hands.manner.frozen, hands.hot));
        if wanted == hands.shown {
            return;
        }
        let layer = &self.ivars().controls;
        // Without the transaction Core Animation would fade and slide the
        // layer into its new state.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let shown = match wanted {
            None => {
                layer.setHidden(true);
                None
            }
            Some((layout, frozen, hot)) => {
                let picture = paint(&layout, frozen, hot);
                match control_picture(&picture) {
                    Some(image) => {
                        let scale = f64::from(hands.scale_percent.max(1)) / 100.0;
                        let bar = layout.bar;
                        // Layers count from the bottom, the layout from the top.
                        let below = i64::from(hands.placed.height) - bar.bottom();
                        let object: &AnyObject = image.as_ref();
                        // SAFETY: a `CGImage` is what a layer's contents
                        // are documented to take.
                        unsafe { layer.setContents(Some(object)) };
                        layer.setContentsScale(scale);
                        layer.setFrame(CGRect::new(
                            CGPoint::new(f64::from(bar.x) / scale, below as f64 / scale),
                            CGSize::new(
                                f64::from(bar.width) / scale,
                                f64::from(bar.height) / scale,
                            ),
                        ));
                        layer.setHidden(false);
                        wanted
                    }
                    None => {
                        layer.setHidden(true);
                        None
                    }
                }
            }
        };
        CATransaction::commit();
        hands.shown = shown;
    }
}

/// A point of the desktop as pixels from the top-left corner of `frame`.
fn local_point(frame: Rect, at: Point) -> Point {
    Point {
        x: at.x.saturating_sub(frame.x),
        y: at.y.saturating_sub(frame.y),
    }
}

/// Where the floating controls of an overlay go, when it shows any now.
fn controls_layout(hands: &Hands) -> Option<ControlLayout> {
    let wanted = hands.binding.is_some()
        && hands.manner.visible
        && hands.manner.show_controls
        && !hands.manner.click_through
        && hands.hover
        && hands.dragging.is_none();
    if !wanted {
        return None;
    }
    ControlLayout::for_surface(hands.placed.size(), hands.scale_percent)
        .map(|layout| layout.with_interactive(hands.manner.interactive))
}

/// The middle button. The further ones of some mice are not for sources:
/// the user may have given them a meaning of their own.
fn other_button(event: &NSEvent) -> Option<PointerButton> {
    (event.buttonNumber() == 2).then_some(PointerButton::Middle)
}

/// What an overlay gives its input to and which source pixel is where,
/// while it is interactive and shows a running source.
fn source_of(hands: &mut Hands, keys: DragKeys) -> Option<(InputTarget, SourceMap)> {
    // While the displays change, the window is not where it belongs and
    // nothing the pointer does would be for what the user aimed at.
    let forwards = hands.manner.forwards_input() && !desktop_is_settling();
    let found = forwards.then(|| {
        let binding = hands.binding.as_ref()?;
        let hub = lock(&binding.hub).upgrade()?;
        let (source, source_size) = hub.input_source()?;
        let source_size = hands.interaction.source_size(source_size);
        let view = *lock(&binding.view);
        let map = SourceMap::new(
            source_size,
            view.crop,
            hands.placed.size(),
            &view.fit,
            &view.style,
            hands.scale_percent,
        )?;
        let target = InputTarget {
            overlay: binding.overlay,
            source,
            source_size,
            keys: keys.held,
            window: None,
            drift: map.drift(),
        };
        Some((target, map))
    });
    let found = found.flatten();
    // Whatever an earlier source is in the middle of ends there.
    let same = found.as_ref().map(|(target, _)| target.source)
        == hands.given_to.map(|target| target.source);
    if !same {
        if desktop_is_settling() {
            let_go(hands);
        } else {
            interrupt(hands);
            withdraw(hands);
        }
    }
    found
}

/// Whether what the pointer does at `at` is for the source: on the picture,
/// but not on the resize band or the controls, and not while Option asks
/// for the overlay itself.
fn is_for_source(hands: &Hands, map: &SourceMap, at: Point, keys: DragKeys) -> bool {
    if hands.interaction.is_holding() {
        return true;
    }
    if hands.dragging.is_some() || hands.pressed.is_some() || keys.no_snap {
        return false;
    }
    let local = local_point(hands.placed, at);
    let on_bar = controls_layout(hands).is_some_and(|controls| controls.is_on_bar(local));
    let band = scaled(GRIP_WIDTH, hands.scale_percent);
    !on_bar
        && grip_at(hands.placed.size(), local.x, local.y, band) == Grip::Move
        && hands.interaction.takes(map, local)
}

/// Names the window a press or a scroll on an overlay of a display is for.
/// Only asked for those: a pointer that hovers does it too often.
fn with_window_hit(target: InputTarget, inputs: &[SourceInput]) -> InputTarget {
    let window = inputs
        .last()
        .zip(MainThreadMarker::new())
        .and_then(|(input, mtm)| window_hit(&target, input.at, mtm));
    InputTarget { window, ..target }
}

/// Gives a press to the source. Returns whether it was for the source;
/// otherwise it is the overlay's.
fn forward_press(
    hands: &mut Hands,
    at: Point,
    keys: DragKeys,
    button: PointerButton,
    clicks: u8,
) -> bool {
    // A release that got lost comes first: until then the source counts in
    // the size it had at the earlier press.
    if hands.interaction.held().contains(&button) {
        forward_release(hands, at, keys, button);
    }
    let Some((target, map)) = source_of(hands, keys) else {
        return false;
    };
    if !is_for_source(hands, &map, at, keys) {
        return false;
    }
    let local = local_point(hands.placed, at);
    let inputs = hands.interaction.pressed(&map, local, button, clicks);
    forward(hands, with_window_hit(target, &inputs), inputs);
    true
}

/// Gives a move during a press to the source. Returns whether there is such
/// a press.
fn forward_held_move(hands: &mut Hands, at: Point, keys: DragKeys) -> bool {
    if !hands.interaction.is_holding() {
        return false;
    }
    let source = source_of(hands, keys);
    let Some((target, map)) = source.filter(|_| hands.interaction.is_holding()) else {
        return false;
    };
    let input = hands.interaction.moved(&map, local_point(hands.placed, at));
    forward(hands, target, input);
    true
}

/// Gives a release to the source. Returns whether its press was the source's.
fn forward_release(hands: &mut Hands, at: Point, keys: DragKeys, button: PointerButton) -> bool {
    let Some((target, map)) = source_of(hands, keys) else {
        return false;
    };
    let local = local_point(hands.placed, at);
    let Some(input) = hands.interaction.released(&map, local, button) else {
        return false;
    };
    forward(hands, target, Some(input));
    true
}

fn forward_scroll(hands: &mut Hands, at: Point, keys: DragKeys, x: i32, y: i32) {
    let Some((target, map)) = source_of(hands, keys) else {
        return;
    };
    if is_for_source(hands, &map, at, keys) {
        let local = local_point(hands.placed, at);
        let input = hands.interaction.scrolled(&map, local, x, y);
        forward(hands, with_window_hit(target, input.as_slice()), input);
    }
}

/// The pointer moved over an overlay with no button held: tells the source
/// where it is, or that it is gone.
fn forward_hover(hands: &mut Hands, at: Point, keys: DragKeys) {
    let source = source_of(hands, keys).filter(|(_, map)| is_for_source(hands, map, at, keys));
    let Some((target, map)) = source else {
        pointer_left(hands);
        return;
    };
    hands.on_source = true;
    let input = hands.interaction.moved(&map, local_point(hands.placed, at));
    forward(hands, target, input);
}

/// The pointer is no longer on the picture.
fn pointer_left(hands: &mut Hands) {
    hands.on_source = false;
    let input = hands.interaction.left();
    if let Some(target) = hands.given_to {
        forward(hands, target, input);
    }
}

/// Takes back what the source has not been given yet.
fn withdraw(hands: &Hands) {
    if let Some(binding) = &hands.binding {
        lock(&binding.forwarder).withdraw(binding.overlay);
    }
}

/// Ends what the source is in the middle of: held buttons come up. The
/// overlay stays with this source, so clicks that are still on their way to
/// it arrive.
fn let_go(hands: &mut Hands) {
    hands.on_source = false;
    if hands.interaction.is_holding() {
        hands.cut_short.extend_from_slice(hands.interaction.held());
        hands.hover = false;
        hands.hot = None;
    }
    let inputs = hands.interaction.interrupted();
    if let Some(target) = hands.given_to {
        forward_to(hands, target, inputs);
    }
}

/// Like [`let_go`], when the overlay no longer forwards to this source.
fn interrupt(hands: &mut Hands) {
    let_go(hands);
    hands.given_to = None;
}

fn forward(hands: &mut Hands, target: InputTarget, inputs: impl IntoIterator<Item = SourceInput>) {
    hands.given_to = Some(target);
    forward_to(hands, target, inputs);
}

fn forward_to(hands: &Hands, target: InputTarget, inputs: impl IntoIterator<Item = SourceInput>) {
    if let Some(binding) = &hands.binding {
        for input in inputs {
            lock(&binding.forwarder).send(target, input);
        }
    }
}

/// The cursor over the picture of an interactive overlay: a hand, or a sign
/// that the source did not take the last input.
fn show_forwarding_cursor(refused: bool) {
    let cursor = if refused {
        NSCursor::operationNotAllowedCursor()
    } else {
        NSCursor::pointingHandCursor()
    };
    cursor.set();
}

/// The cursor for what a press at this place would do, or is doing.
// The cursors that replace the two resize cursors exist from macOS 15 on;
// the app runs on macOS 14.
#[allow(deprecated)]
fn show_cursor(grip: Grip, held: bool) {
    let cursor = match grip {
        Grip::Move if held => NSCursor::closedHandCursor(),
        Grip::Move => NSCursor::arrowCursor(),
        Grip::Resize(edges) => {
            let horizontal = edges.left || edges.right;
            let vertical = edges.top || edges.bottom;
            match (horizontal, vertical) {
                (true, false) => NSCursor::resizeLeftRightCursor(),
                (false, true) => NSCursor::resizeUpDownCursor(),
                // AppKit has no diagonal resize cursors before macOS 15.
                _ => NSCursor::crosshairCursor(),
            }
        }
    };
    cursor.set();
}

/// The painted controls as an image a layer can show.
fn control_picture(picture: &ControlImage) -> Option<CFRetained<CGImage>> {
    let (width, height) = (picture.size.width as usize, picture.size.height as usize);
    if width == 0 || height == 0 || picture.rgba.len() != width * height * 4 {
        return None;
    }
    let data = CFData::from_bytes(&picture.rgba);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // The device's own colours, like the picture of the overlay itself.
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: the provider holds exactly `height` rows of `width` pixels
    // of four premultiplied 8-bit components, as described, and no decode
    // array is given.
    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
            Some(&provider),
            ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// The part of each display that the menu bar and the Dock leave free, in
/// AppKit points, by display id.
/// Whether a window found at `real` was moved away from `tracked` by
/// someone else. Going to points and back can cost a pixel, which is not
/// a move.
fn displaced(real: Rect, tracked: Rect) -> bool {
    const SLACK: u32 = 2;
    real.width > 0
        && real.height > 0
        && (real.x.abs_diff(tracked.x) > SLACK
            || real.y.abs_diff(tracked.y) > SLACK
            || real.width.abs_diff(tracked.width) > SLACK
            || real.height.abs_diff(tracked.height) > SLACK)
}

pub(crate) fn work_areas(mtm: MainThreadMarker) -> Vec<(u32, PointRect)> {
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(mtm)
        .iter()
        .filter_map(|screen| {
            let number = screen
                .deviceDescription()
                .objectForKey(&key)?
                .downcast::<NSNumber>()
                .ok()?;
            let free = screen.visibleFrame();
            Some((
                number.unsignedIntValue(),
                PointRect {
                    x: free.origin.x,
                    y: free.origin.y,
                    width: free.size.width,
                    height: free.size.height,
                },
            ))
        })
        .collect()
}
