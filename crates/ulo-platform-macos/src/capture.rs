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

use crate::MacError;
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

struct OutputState {
    sink: Mutex<Sink>,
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
            if frame_status(sample_buffer).is_some_and(|status| status != SCFrameStatus::Complete) {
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
        }
    }
);

impl StreamOutput {
    fn new(sink: Sink) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputState {
            sink: Mutex::new(sink),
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
        if config.frame_size.is_empty() || config.frames_per_second == 0 {
            return Err(MacError::EmptySize);
        }
        let filter = content_filter(content, target, config)?;

        // SAFETY: plain setters on a configuration object we own.
        let configuration = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(config.frame_size.width as usize);
            configuration.setHeight(config.frame_size.height as usize);
            configuration.setPixelFormat(PIXEL_FORMAT_BGRA);
            configuration.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: config.frames_per_second as i32,
                flags: objc2_core_media::CMTimeFlags::Valid,
                epoch: 0,
            });
            configuration.setShowsCursor(config.show_cursor);
            // The smallest pool that still lets one frame be on screen while
            // the next is drawn and a third is captured.
            configuration.setQueueDepth(3);
            configuration
        };

        let output = StreamOutput::new(Box::new(sink));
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

fn content_filter(
    content: &ShareableContent,
    target: CaptureTarget,
    config: &CaptureConfig,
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
            let own_application = config
                .exclude_own_windows
                .then(|| content.current_application())
                .flatten();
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
