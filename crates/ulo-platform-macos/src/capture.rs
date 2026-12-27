//! Screen and window capture with ScreenCaptureKit.
//!
//! Frames arrive as IOSurface-backed sample buffers on a private serial
//! queue and are handed to the sink without their pixels being touched.
//!
//! Nothing here asks for the Screen Recording permission on its own.
//! [`has_permission`] only reads the current state, and every entry point
//! returns [`MacError::PermissionDenied`] instead of triggering the system
//! prompt. [`request_permission`] is the one explicit way to ask.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{
    DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained, GlobalQueueIdentifier,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::CVPixelBufferGetIOSurface;
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString,
};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCRunningApplication, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput,
    SCStreamOutputType, SCWindow,
};
use ulo_core::Size;
use ulo_core::engine::SensitiveText;

use crate::MacError;
use crate::desktop::PointRect;
use crate::frame::{Frame, PIXEL_FORMAT_BGRA, Surface, host_time_now};

/// How long to wait for ScreenCaptureKit to answer an asynchronous request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether this process may record the screen. Never shows a prompt.
pub fn has_permission() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Asks the user for the Screen Recording permission. The first call shows
/// the system prompt; macOS applies a new grant only after the app restarts.
pub fn request_permission() -> bool {
    CGRequestScreenCaptureAccess()
}

/// A display that can be captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayInfo {
    /// The CoreGraphics display id. Stable while the display stays connected.
    pub id: u32,
    /// Size in points. Multiply by the display's scale factor for pixels.
    pub size: Size,
}

/// A window that can be captured. Deliberately has no title: titles are
/// personal data and are only read where the user interface shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowInfo {
    /// The window server's id for the window.
    pub id: u32,
    /// Process that owns the window, when known.
    pub process_id: Option<i32>,
    /// Size in points.
    pub size: Size,
    pub on_screen: bool,
    /// 0 for normal application windows.
    pub layer: isize,
}

/// A window with everything the source list shows about it. The title and
/// the application's name and identifier are personal data: they travel as
/// [`SensitiveText`] and are never logged.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WindowDetails {
    pub id: u32,
    pub process_id: Option<i32>,
    /// Position and size in global points (origin at the top-left corner of
    /// the primary display).
    pub frame: PointRect,
    pub on_screen: bool,
    pub layer: isize,
    pub title: SensitiveText,
    pub app_name: SensitiveText,
    pub app_key: SensitiveText,
}

/// A snapshot of what can be captured right now.
#[derive(Debug)]
pub struct ShareableContent {
    inner: Retained<SCShareableContent>,
}

// SAFETY: SCShareableContent and the SCDisplay, SCWindow and
// SCRunningApplication objects it holds are immutable value objects.
unsafe impl Send for ShareableContent {}
// SAFETY: see above.
unsafe impl Sync for ShareableContent {}

impl ShareableContent {
    /// Asks the system what can be captured. Blocks for a moment.
    pub fn current() -> Result<Self, MacError> {
        if !has_permission() {
            return Err(MacError::PermissionDenied);
        }
        let (sender, receiver) = mpsc::channel();
        let handler = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                // SAFETY: ScreenCaptureKit passes either a valid object or null
                // for each argument, valid for the duration of the call.
                let result = match unsafe { Retained::retain(content) } {
                    Some(content) => Ok(Self { inner: content }),
                    None => Err(match unsafe { error.as_ref() } {
                        Some(error) => MacError::capture("listing sources failed", error),
                        None => MacError::Capture("listing sources failed".to_owned()),
                    }),
                };
                let _ = sender.send(result);
            },
        );
        // SAFETY: the block has the signature the method expects and is
        // copied by ScreenCaptureKit before this call returns.
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
        receiver
            .recv_timeout(REQUEST_TIMEOUT)
            .map_err(|_| MacError::Timeout("the list of capture sources"))?
    }

    pub fn displays(&self) -> Vec<DisplayInfo> {
        // SAFETY: plain property reads on immutable objects.
        unsafe {
            self.inner
                .displays()
                .iter()
                .map(|display| DisplayInfo {
                    id: display.displayID(),
                    size: Size::new(
                        display.width().max(0) as u32,
                        display.height().max(0) as u32,
                    ),
                })
                .collect()
        }
    }

    pub fn windows(&self) -> Vec<WindowInfo> {
        // SAFETY: plain property reads on immutable objects.
        unsafe {
            self.inner
                .windows()
                .iter()
                .map(|window| {
                    let frame = window.frame();
                    WindowInfo {
                        id: window.windowID(),
                        process_id: window.owningApplication().map(|app| app.processID()),
                        size: Size::new(
                            frame.size.width.max(0.0) as u32,
                            frame.size.height.max(0.0) as u32,
                        ),
                        on_screen: window.isOnScreen(),
                        layer: window.windowLayer(),
                    }
                })
                .collect()
        }
    }

    /// Every window with its title and application, topmost first as the
    /// system lists them.
    pub(crate) fn window_details(&self) -> Vec<WindowDetails> {
        // SAFETY: plain property reads on immutable objects.
        unsafe {
            self.inner
                .windows()
                .iter()
                .map(|window| {
                    let application = window.owningApplication();
                    let text = |value: Option<Retained<NSString>>| {
                        SensitiveText::new(value.map(|v| v.to_string()).unwrap_or_default())
                    };
                    WindowDetails {
                        id: window.windowID(),
                        process_id: application.as_ref().map(|app| app.processID()),
                        frame: PointRect::from(window.frame()),
                        on_screen: window.isOnScreen(),
                        layer: window.windowLayer(),
                        title: text(window.title()),
                        app_name: text(application.as_ref().map(|app| app.applicationName())),
                        app_key: text(application.as_ref().map(|app| app.bundleIdentifier())),
                    }
                })
                .collect()
        }
    }

    /// Whether the list names this process, which it does once the process
    /// owns a window the window server knows. Only then can a display
    /// capture leave the app's own windows out.
    pub(crate) fn lists_this_app(&self) -> bool {
        self.current_application().is_some()
    }

    pub(crate) fn has_display(&self, id: u32) -> bool {
        self.display(id).is_some()
    }

    fn display(&self, id: u32) -> Option<Retained<SCDisplay>> {
        // SAFETY: plain property reads on immutable objects.
        unsafe {
            self.inner
                .displays()
                .iter()
                .find(|display| display.displayID() == id)
        }
    }

    fn window(&self, id: u32) -> Option<Retained<SCWindow>> {
        // SAFETY: plain property reads on immutable objects.
        unsafe {
            self.inner
                .windows()
                .iter()
                .find(|window| window.windowID() == id)
        }
    }

    /// This process as ScreenCaptureKit sees it. `None` until the process
    /// owns at least one window.
    fn current_application(&self) -> Option<Retained<SCRunningApplication>> {
        let own = std::process::id() as i32;
        // SAFETY: plain property reads on immutable objects.
        unsafe {
            self.inner
                .applications()
                .iter()
                .find(|app| app.processID() == own)
        }
    }
}

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// A whole display, by CoreGraphics display id.
    Display(u32),
    /// One window, by window id, independent of what covers it.
    Window(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Size of the delivered frames in pixels. The system scales to it.
    pub frame_size: Size,
    /// Upper limit. The system delivers fewer frames while nothing changes.
    pub frames_per_second: u32,
    pub show_cursor: bool,
    /// Leave this application's own windows out of a display capture, so an
    /// overlay never shows itself. Only effective once the application has a
    /// window, so create the overlay before starting the capture.
    pub exclude_own_windows: bool,
}

type Sink = Box<dyn FnMut(Frame) + Send>;

/// What a display capture does with this application's own windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnWindows {
    /// They are captured like any other.
    Include,
    /// They are left out when the system lists this application, and
    /// captured otherwise.
    ExcludeIfListed,
    /// They are left out, and the capture does not start when that cannot
    /// be arranged: an overlay must never show itself.
    Exclude,
}

/// What a capture reports besides frames. Both run on ScreenCaptureKit's
/// threads and must not block.
#[derive(Default)]
pub(crate) struct StreamEvents {
    /// The source did not change since the last frame, so there is no new
    /// picture. Arrives at most as often as frames would.
    pub idle: Option<Box<dyn FnMut() + Send>>,
    /// The system ended the capture. The argument is ScreenCaptureKit's
    /// error code, which names no window or application.
    pub stopped: Option<Box<dyn Fn(isize) + Send + Sync>>,
}

/// The settings of a stream that can change while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamSettings {
    /// Size of the delivered frames in pixels.
    pub frame_size: Size,
    /// Shortest time between two frames.
    pub frame_interval: Duration,
    pub show_cursor: bool,
}

impl From<&CaptureConfig> for StreamSettings {
    fn from(config: &CaptureConfig) -> Self {
        Self {
            frame_size: config.frame_size,
            frame_interval: Duration::from_secs(1) / config.frames_per_second.max(1),
            show_cursor: config.show_cursor,
        }
    }
}

struct OutputState {
    sink: Mutex<Sink>,
    idle: Mutex<Option<Box<dyn FnMut() + Send>>>,
    stopped: Option<Box<dyn Fn(isize) + Send + Sync>>,
    sequence: AtomicU64,
    stopped_by_system: AtomicBool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "ULOStreamOutput"]
    #[ivars = OutputState]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            // Only complete frames carry new content. Idle, blank, suspended
            // and start or stop markers are not pictures to show.
            let status = frame_status(sample_buffer);
            if status.is_some_and(|status| status != SCFrameStatus::Complete) {
                if status == Some(SCFrameStatus::Idle) {
                    let mut idle = self
                        .ivars()
                        .idle
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if let Some(idle) = idle.as_mut() {
                        idle();
                    }
                }
                return;
            }
            // SAFETY: the sample buffer is valid for the duration of the call.
            let Some(image) = (unsafe { sample_buffer.image_buffer() }) else {
                return;
            };
            let Some(surface) = CVPixelBufferGetIOSurface(Some(&image)) else {
                return;
            };
            // Timed from arrival here. The sample's own timestamp is the
            // display time of the source frame, which can lie slightly in
            // the future and so cannot be the start of a latency.
            let captured_at = host_time_now();
            let state = self.ivars();
            let sequence = state.sequence.fetch_add(1, Ordering::Relaxed);
            let frame = Frame::new(Surface::from_retained(surface), captured_at, sequence);
            let mut sink = state.sink.lock().unwrap_or_else(PoisonError::into_inner);
            (*sink)(frame);
        }
    }

    unsafe impl SCStreamDelegate for StreamOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
            self.ivars()
                .stopped_by_system
                .store(true, Ordering::Release);
            // Domain and code only: no titles or content can leak this way.
            tracing::warn!(
                domain = %error.domain(),
                code = error.code(),
                "capture stream stopped by the system"
            );
            if let Some(stopped) = &self.ivars().stopped {
                stopped(error.code());
            }
        }
    }
);

impl StreamOutput {
    fn new(sink: Sink, events: StreamEvents) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputState {
            sink: Mutex::new(sink),
            idle: Mutex::new(events.idle),
            stopped: events.stopped,
            sequence: AtomicU64::new(0),
            stopped_by_system: AtomicBool::new(false),
        });
        // SAFETY: NSObject's `init` is the designated initializer of the superclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// Reads ScreenCaptureKit's status attachment. `None` when the sample has no
/// readable status, in which case the image buffer decides.
fn frame_status(sample_buffer: &CMSampleBuffer) -> Option<SCFrameStatus> {
    // SAFETY: the sample buffer is valid, and asking not to create the
    // attachments array leaves it unchanged.
    let attachments = unsafe { sample_buffer.sample_attachments_array(false) }?;
    // SAFETY: CFArray is toll-free bridged to NSArray, and the reference
    // does not outlive `attachments`.
    let attachments: &NSArray = unsafe { &*CFRetained::as_ptr(&attachments).as_ptr().cast() };
    let info = attachments.firstObject()?.downcast::<NSDictionary>().ok()?;
    // SAFETY: an immutable NSString constant exported by ScreenCaptureKit.
    let key: &NSString = unsafe { SCStreamFrameInfoStatus };
    let status = info.objectForKey(key)?.downcast::<NSNumber>().ok()?;
    Some(SCFrameStatus(status.integerValue()))
}

/// A running capture. Stops when dropped.
pub struct CaptureSession {
    stream: Retained<SCStream>,
    output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    running: bool,
}

impl std::fmt::Debug for CaptureSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureSession")
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

// SAFETY: SCStream's methods may be called from any thread, and the output
// object's state is made of atomics and a mutex.
unsafe impl Send for CaptureSession {}

impl CaptureSession {
    /// Starts capturing `target` and delivering frames to `sink`, which runs
    /// on the session's own serial queue and must not block.
    pub fn start(
        content: &ShareableContent,
        target: CaptureTarget,
        config: &CaptureConfig,
        sink: impl FnMut(Frame) + Send + 'static,
    ) -> Result<Self, MacError> {
        if config.frames_per_second == 0 {
            return Err(MacError::EmptySize);
        }
        Self::start_with_events(
            content,
            target,
            &StreamSettings::from(config),
            if config.exclude_own_windows {
                OwnWindows::ExcludeIfListed
            } else {
                OwnWindows::Include
            },
            sink,
            StreamEvents::default(),
        )
    }

    /// Like [`CaptureSession::start`], and also reports idle samples and the
    /// end of the capture.
    pub(crate) fn start_with_events(
        content: &ShareableContent,
        target: CaptureTarget,
        settings: &StreamSettings,
        own_windows: OwnWindows,
        sink: impl FnMut(Frame) + Send + 'static,
        events: StreamEvents,
    ) -> Result<Self, MacError> {
        if settings.frame_size.is_empty() || settings.frame_interval.is_zero() {
            return Err(MacError::EmptySize);
        }
        let filter = content_filter(content, target, own_windows)?;
        let configuration = stream_configuration(settings);

        let output = StreamOutput::new(Box::new(sink), events);
        // Frames are drawn on this queue, so it runs at the scheduling class
        // of work the user is watching, not as background work.
        let interactive = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        let queue = DispatchQueue::new_with_target(
            "app.ulo.capture",
            DispatchQueueAttr::SERIAL,
            Some(&interactive),
        );
        // SAFETY: the filter and configuration are valid, and the delegate
        // and output are kept alive by this session for the stream's lifetime.
        let stream = unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration,
                Some(ProtocolObject::from_ref(&*output)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| MacError::capture("attaching the frame handler failed", &e))?;
            stream
        };

        let mut session = Self {
            stream,
            output,
            _queue: queue,
            running: false,
        };
        let started = session.wait_for("the capture to start", |stream, handler| {
            // SAFETY: the block is copied by ScreenCaptureKit.
            unsafe { stream.startCaptureWithCompletionHandler(Some(handler)) }
        });
        if let Err(error) = started {
            // The start may still succeed after a timeout. Ask for a stop
            // without waiting, so no capture runs that nobody owns.
            if matches!(error, MacError::Timeout(_)) {
                // SAFETY: stopping a stream that has not started only yields
                // an error, which there is no handler to receive.
                unsafe { session.stream.stopCaptureWithCompletionHandler(None) };
            }
            return Err(error);
        }
        session.running = true;
        Ok(session)
    }

    /// A handle that changes the stream's settings while it runs.
    pub(crate) fn control(&self) -> StreamControl {
        StreamControl {
            stream: self.stream.clone(),
        }
    }

    /// Frames delivered so far.
    pub fn frames_delivered(&self) -> u64 {
        self.output.ivars().sequence.load(Ordering::Relaxed)
    }

    /// Whether the system ended the capture, for example because the source
    /// window was closed or the permission was withdrawn.
    pub fn stopped_by_system(&self) -> bool {
        self.output
            .ivars()
            .stopped_by_system
            .load(Ordering::Acquire)
    }

    /// Stops the capture and waits until ScreenCaptureKit confirms it.
    pub fn stop(&mut self) -> Result<(), MacError> {
        if !self.running {
            return Ok(());
        }
        self.running = false;
        let result = self.wait_for("the capture to stop", |stream, handler| {
            // SAFETY: the block is copied by ScreenCaptureKit.
            unsafe { stream.stopCaptureWithCompletionHandler(Some(handler)) }
        });
        // A stream the system already stopped reports an error here; the
        // session is stopped either way.
        if self.stopped_by_system() {
            return Ok(());
        }
        result
    }

    fn wait_for(
        &mut self,
        what: &'static str,
        request: impl FnOnce(&SCStream, &block2::DynBlock<dyn Fn(*mut NSError)>),
    ) -> Result<(), MacError> {
        let (sender, receiver) = mpsc::channel();
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: null or a valid error for the duration of the call.
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err(MacError::capture(what, error)),
                None => Ok(()),
            };
            let _ = sender.send(result);
        });
        request(&self.stream, &handler);
        receiver
            .recv_timeout(REQUEST_TIMEOUT)
            .map_err(|_| MacError::Timeout(what))?
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            tracing::warn!(%error, "capture did not stop cleanly");
        }
    }
}

fn stream_configuration(settings: &StreamSettings) -> Retained<SCStreamConfiguration> {
    // SAFETY: plain setters on a configuration object we own.
    unsafe {
        let configuration = SCStreamConfiguration::new();
        configuration.setWidth(settings.frame_size.width as usize);
        configuration.setHeight(settings.frame_size.height as usize);
        configuration.setPixelFormat(PIXEL_FORMAT_BGRA);
        configuration.setMinimumFrameInterval(CMTime {
            value: i64::try_from(settings.frame_interval.as_micros()).unwrap_or(i64::MAX),
            timescale: 1_000_000,
            flags: objc2_core_media::CMTimeFlags::Valid,
            epoch: 0,
        });
        configuration.setShowsCursor(settings.show_cursor);
        // The source always fills the frame, whatever size was asked for: a
        // capture at reduced resolution, or a window that has just been
        // resized, is scaled instead of being padded.
        configuration.setScalesToFit(true);
        // A window is captured without the shadow the system draws around it.
        configuration.setIgnoreShadowsSingleWindow(true);
        // One frame being captured, the one the session keeps to show a
        // still source to a new overlay, and the frames overlays are drawing.
        // Overlays of one source normally draw the same frame; only an
        // overlay that waits for a drawable holds on to an older one, and
        // this leaves room for three of those before the capture has no
        // surface left to write into.
        configuration.setQueueDepth(6);
        configuration
    }
}

/// Changes the settings of a running capture from any thread.
pub(crate) struct StreamControl {
    stream: Retained<SCStream>,
}

// SAFETY: SCStream's methods may be called from any thread.
unsafe impl Send for StreamControl {}
// SAFETY: see above.
unsafe impl Sync for StreamControl {}

impl StreamControl {
    /// Asks the stream to continue with new settings. Does not wait: the
    /// stream switches over within a few frames. `refused` runs, on one of
    /// ScreenCaptureKit's threads, when the stream did not take the
    /// settings, so the caller can ask again.
    pub(crate) fn reconfigure(
        &self,
        settings: &StreamSettings,
        refused: impl Fn() + Send + Sync + 'static,
    ) {
        if settings.frame_size.is_empty() || settings.frame_interval.is_zero() {
            return;
        }
        let configuration = stream_configuration(settings);
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: null or a valid error for the duration of the call.
            if let Some(error) = unsafe { error.as_ref() } {
                tracing::debug!(
                    domain = %error.domain(),
                    code = error.code(),
                    "capture settings were not applied"
                );
                refused();
            }
        });
        // SAFETY: the configuration is valid and the block is copied by
        // ScreenCaptureKit.
        unsafe {
            self.stream
                .updateConfiguration_completionHandler(&configuration, Some(&handler));
        }
    }
}

fn content_filter(
    content: &ShareableContent,
    target: CaptureTarget,
    own_windows: OwnWindows,
) -> Result<Retained<SCContentFilter>, MacError> {
    match target {
        CaptureTarget::Window(id) => {
            let window = content.window(id).ok_or(MacError::SourceUnavailable)?;
            // SAFETY: the window comes from ScreenCaptureKit's own list.
            Ok(unsafe {
                SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window)
            })
        }
        CaptureTarget::Display(id) => {
            let display = content.display(id).ok_or(MacError::SourceUnavailable)?;
            let own_application = match own_windows {
                OwnWindows::Include => None,
                OwnWindows::ExcludeIfListed => content.current_application(),
                OwnWindows::Exclude => Some(
                    content
                        .current_application()
                        .ok_or(MacError::SelfExclusion)?,
                ),
            };
            let no_windows = NSArray::<SCWindow>::new();
            // SAFETY: the display and application come from ScreenCaptureKit's own list.
            Ok(unsafe {
                match own_application {
                    Some(application) => {
                        SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                            SCContentFilter::alloc(),
                            &display,
                            &NSArray::from_retained_slice(&[application]),
                            &no_windows,
                        )
                    }
                    None => SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &no_windows,
                    ),
                }
            })
        }
    }
}
