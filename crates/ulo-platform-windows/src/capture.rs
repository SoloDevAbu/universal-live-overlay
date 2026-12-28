//! Live capture of a monitor or a window with Windows Graphics Capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, PoisonError};
use std::time::Duration;

use windows::Foundation::Metadata::ApiInformation;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureDirtyRegionMode, GraphicsCaptureItem,
    GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
use windows::Win32::Foundation::{HANDLE, HWND, POINT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
use windows::core::{IInspectable, Interface, factory, h};

use crate::error::{Context, PlatformError, Result, classify};
use crate::event::WakeEvent;
use crate::frame::{Frame, FrameSource, PixelSize};
use crate::gpu::GpuDevice;
use crate::time::QpcTime;

/// Whether this Windows build says which parts of a captured frame changed
/// (Windows 11 24H2 and later).
pub fn reports_changed_regions() -> bool {
    static REPORTED: OnceLock<bool> = OnceLock::new();
    *REPORTED.get_or_init(|| {
        ApiInformation::IsPropertyPresent(
            h!("Windows.Graphics.Capture.GraphicsCaptureSession"),
            h!("DirtyRegionMode"),
        )
        .unwrap_or(false)
    })
}

/// The answer of Windows about captures without the yellow border around the
/// source, and the captures that started before it came.
struct BorderAnswer {
    answered: bool,
    waiting: Vec<GraphicsCaptureSession>,
}

static BORDER_ANSWER: Mutex<BorderAnswer> = Mutex::new(BorderAnswer {
    answered: false,
    waiting: Vec::new(),
});

fn border_answer() -> MutexGuard<'static, BorderAnswer> {
    BORDER_ANSWER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks Windows once for the right to capture without the border. Without
/// having asked, switching the border off succeeds and changes nothing. The
/// answer is awaited on a thread of its own: this never blocks, and a failure
/// only leaves the border where it is.
pub(crate) fn ask_to_capture_without_border() {
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        let known =
            ApiInformation::IsTypePresent(h!("Windows.Graphics.Capture.GraphicsCaptureAccess"));
        if !known.unwrap_or(false) {
            // Windows 10, which always draws the border.
            border_answer().answered = true;
            return;
        }
        let asking = std::thread::Builder::new()
            .name("ulo-capture-border".into())
            .spawn(|| {
                match GraphicsCaptureAccess::RequestAccessAsync(
                    GraphicsCaptureAccessKind::Borderless,
                )
                .and_then(|request| request.join())
                {
                    Ok(AppCapabilityAccessStatus::Allowed) => {}
                    Ok(status) => tracing::info!(
                        status = status.0,
                        "Windows keeps the border around captures"
                    ),
                    Err(error) => tracing::info!(
                        code = error.code().0,
                        "could not ask for captures without a border"
                    ),
                }
                border_answered();
            });
        if asking.is_err() {
            border_answered();
        }
    });
}

/// Switches the border off for the captures that started before the answer.
fn border_answered() {
    let waiting = {
        let mut answer = border_answer();
        answer.answered = true;
        std::mem::take(&mut answer.waiting)
    };
    for session in waiting {
        // Fails for a capture that has ended meanwhile.
        let _ = session.SetIsBorderRequired(false);
    }
}

/// Switches the border around the source of a capture off, now or as soon as
/// Windows allows it.
fn remove_border(session: &GraphicsCaptureSession) {
    ask_to_capture_without_border();
    {
        let mut answer = border_answer();
        if !answer.answered {
            // Not switched off yet: Windows might take the second attempt for
            // no change after ignoring the first.
            answer.waiting.push(session.clone());
            return;
        }
    }
    let _ = session.SetIsBorderRequired(false);
}

/// Lets go of a capture that ends before Windows has answered.
fn stop_waiting_for_border(session: &GraphicsCaptureSession) {
    border_answer().waiting.retain(|other| other != session);
}

/// A part of a frame, in pixels of the frame: left, top, width, height.
pub type ChangedRegion = [i32; 4];

/// Buffers in the frame pool. One is being drawn while the system fills the
/// other. More would only add memory and latency.
const POOL_BUFFERS: i32 = 2;

/// Whether this Windows build offers Windows Graphics Capture.
pub fn is_capture_supported() -> bool {
    // Asked once: the answer cannot change while the process runs, and every
    // call opens a connection to a system service that is never closed.
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| GraphicsCaptureSession::IsSupported().unwrap_or(false))
}

/// The monitor that holds the taskbar.
pub fn primary_monitor() -> HMONITOR {
    // SAFETY: no pointers are passed. With this flag the call always returns a monitor.
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }
}

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// A whole monitor.
    Monitor(HMONITOR),
    /// One top-level window, also while other windows cover it.
    Window(HWND),
}

impl CaptureTarget {
    /// The window with the handle value that [`crate::OverlayWindow::raw_handle`]
    /// or the system returned. A value that is not a window fails when the
    /// capture starts.
    pub fn from_raw_window(handle: isize) -> Self {
        Self::Window(HWND(handle as *mut core::ffi::c_void))
    }
}

/// Options of a capture session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureOptions {
    /// Draw the mouse pointer into the frames.
    pub cursor: bool,
    /// Let the system draw its yellow border around the captured source. It
    /// can only be switched off on Windows 11; Windows 10 always draws it.
    pub border: bool,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            cursor: true,
            border: false,
        }
    }
}

/// A running capture of one monitor or window.
///
/// The system delivers frames into a small pool of GPU textures, and only
/// when the source's content changes. A frame that is not fetched keeps its
/// buffer, so a session nobody draws from stops costing anything once the pool
/// is full. Dropping the session stops the capture and frees the pool.
#[derive(Debug)]
pub struct WgcSession {
    device: IDirect3DDevice,
    // Held so the source stays referenced for as long as it is captured.
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    frame_event: Arc<WakeEvent>,
    arrived: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    frame_token: i64,
    closed_token: i64,
    /// What changed between the frame before the last one handed out and
    /// that one. `None` when the system did not say.
    changed: Option<Vec<ChangedRegion>>,
}

impl WgcSession {
    /// Starts capturing `target` into textures of `gpu`.
    pub fn start(gpu: &GpuDevice, target: CaptureTarget, options: CaptureOptions) -> Result<Self> {
        Self::start_waking(gpu, target, options, Arc::new(WakeEvent::new()?))
    }

    /// Like [`WgcSession::start`], but the session signals `frame_event`
    /// instead of an event of its own. Many sessions can share one event,
    /// so the thread that serves them waits on a single handle however many
    /// captures run; [`WgcSession::take_arrived`] then says which one woke it.
    pub(crate) fn start_waking(
        gpu: &GpuDevice,
        target: CaptureTarget,
        options: CaptureOptions,
        frame_event: Arc<WakeEvent>,
    ) -> Result<Self> {
        if !is_capture_supported() {
            return Err(PlatformError::CaptureUnsupported);
        }
        let item = capture_item(target)?;

        let device = gpu.winrt_device()?;
        let pool_size = item.Size().context("read source size")?;
        let pool_size = SizeInt32 {
            Width: pool_size.Width.max(1),
            Height: pool_size.Height.max(1),
        };
        // Free-threaded: frames arrive on a system thread, so no thread of
        // ours needs a dispatcher queue.
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_BUFFERS,
            pool_size,
        )
        .context("create frame pool")?;

        // From here on a failure must close the pool, or its buffers and
        // threads would stay until the process ends.
        let pool = PoolGuard(Some(pool));
        let arrived = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));

        // The handlers only wake the overlay thread. Frames are fetched there,
        // so no GPU object crosses threads.
        let wake = Arc::clone(&frame_event);
        let arrived_flag = Arc::clone(&arrived);
        let frame_token = pool
            .get()
            .FrameArrived(
                &TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
                    arrived_flag.store(true, Ordering::Release);
                    wake.set();
                    Ok(())
                }),
            )
            .context("subscribe to frames")?;
        let wake = Arc::clone(&frame_event);
        let closed_flag = Arc::clone(&closed);
        let closed_token = item
            .Closed(
                &TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                    closed_flag.store(true, Ordering::Release);
                    wake.set();
                    Ok(())
                }),
            )
            .context("subscribe to source closing")?;

        let session = pool
            .get()
            .CreateCaptureSession(&item)
            .context("create capture session")?;
        // Both settings are missing on older Windows 10 builds. Capture works
        // without them, so a failure here is not an error.
        let _ = session.SetIsCursorCaptureEnabled(options.cursor);
        if options.border {
            let _ = session.SetIsBorderRequired(true);
        } else {
            remove_border(&session);
        }
        if reports_changed_regions() {
            // The whole frame is still rendered; the system only adds what
            // changed in it.
            let _ = session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly);
        }
        if let Err(error) = session.StartCapture() {
            stop_waiting_for_border(&session);
            let _ = session.Close();
            return Err(classify("start capture", error));
        }

        Ok(Self {
            device,
            item,
            pool: pool.release(),
            session,
            pool_size,
            frame_event,
            arrived,
            closed,
            frame_token,
            closed_token,
            changed: None,
        })
    }

    /// What changed in the frame last handed out, compared with the one
    /// handed out before it. `None` when the system did not say, which is
    /// always the case before Windows 11 24H2. Can be asked once per frame.
    pub(crate) fn take_changed(&mut self) -> Option<Vec<ChangedRegion>> {
        self.changed.take()
    }

    /// Whether a frame has arrived since this was last asked. Lets a thread
    /// that serves several sessions through one wake event skip the ones
    /// with nothing new.
    pub(crate) fn take_arrived(&self) -> bool {
        self.arrived.swap(false, Ordering::AcqRel)
    }

    /// Makes the system deliver a frame of the source as it is now, also
    /// when the source is not changing.
    ///
    /// A capture only delivers a frame when its source changes, and a pool
    /// that was left full holds the oldest frames, not the newest. Giving the
    /// pool new buffers discards those and makes the system fill one with
    /// the current picture. The capture session itself keeps running: a new
    /// session would cost a system handle that is never returned. When the
    /// pool was already empty, a source that stands still sometimes sends
    /// nothing; the caller then has to start a new capture after all.
    pub(crate) fn request_fresh_frame(&mut self) -> Result<()> {
        self.pool
            .Recreate(
                &self.device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                POOL_BUFFERS,
                self.pool_size,
            )
            .map_err(|error| classify("renew frame pool", error))
    }

    /// Asks the system not to deliver frames more often than every
    /// `interval`, so a fast source shown slowly is not copied in full.
    /// `None` lifts the limit. Only newer Windows 11 builds have the
    /// setting; elsewhere this does nothing and the overlay's own pacing
    /// drops the surplus frames.
    pub(crate) fn set_min_update_interval(&self, interval: Option<Duration>) {
        let ticks = interval.map_or(0, |interval| {
            i64::try_from(interval.as_nanos() / 100).unwrap_or(i64::MAX)
        });
        let _ = self
            .session
            .SetMinUpdateInterval(TimeSpan { duration: ticks });
    }

    /// Whether the captured window was closed or the monitor disconnected.
    pub fn is_source_lost(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Size of the source in physical pixels, as of the last frame.
    pub fn source_size(&self) -> PixelSize {
        size_of_pool(self.pool_size)
    }

    fn newest_capture_frame(&mut self) -> Result<Option<Direct3D11CaptureFrame>> {
        let mut newest: Option<Direct3D11CaptureFrame> = None;
        // Frames that are passed over changed something too: what changed
        // since the frame handed out last is the sum over all of them.
        let mut changed = reports_changed_regions().then(Vec::new);
        loop {
            match self.pool.TryGetNextFrame() {
                Ok(frame) => {
                    match (changed.as_mut(), frame.DirtyRegions()) {
                        (Some(changed), Ok(regions)) => changed.extend(
                            regions
                                .into_iter()
                                .map(|region| [region.X, region.Y, region.Width, region.Height]),
                        ),
                        _ => changed = None,
                    }
                    if let Some(stale) = newest.replace(frame) {
                        let _ = stale.Close();
                    }
                }
                // An empty pool is reported as an error that carries the
                // success code. Anything else is a real failure, such as a
                // removed graphics device, and must not look like "no frame".
                Err(error) if error.code().is_ok() => {
                    self.changed = if newest.is_some() { changed } else { None };
                    return Ok(newest);
                }
                Err(error) => {
                    if let Some(frame) = newest {
                        let _ = frame.Close();
                    }
                    self.changed = None;
                    return Err(classify("get captured frame", error));
                }
            }
        }
    }
}

impl FrameSource for WgcSession {
    fn wake_handle(&self) -> HANDLE {
        self.frame_event.raw()
    }

    fn next_frame(&mut self) -> Result<Option<Frame>> {
        if self.is_source_lost() {
            return Err(PlatformError::SourceLost);
        }
        let Some(capture_frame) = self.newest_capture_frame()? else {
            return Ok(None);
        };

        let content = capture_frame.ContentSize().context("read frame size")?;
        let timestamp = capture_frame
            .SystemRelativeTime()
            .context("read frame time")?;
        let surface = capture_frame.Surface().context("get frame surface")?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast().context("get frame texture")?;
        // SAFETY: plain COM call on a live interface.
        let texture: ID3D11Texture2D =
            unsafe { access.GetInterface() }.context("get frame texture")?;

        let texture_size = size_of_pool(self.pool_size);
        let frame = Frame {
            texture,
            texture_size,
            // Right after the source grew, its content is larger than the
            // buffer it was delivered in. What fits is shown.
            content_size: PixelSize::new(
                u32::try_from(content.Width)
                    .unwrap_or(0)
                    .min(texture_size.width),
                u32::try_from(content.Height)
                    .unwrap_or(0)
                    .min(texture_size.height),
            ),
            timestamp: QpcTime::from_ticks(timestamp.duration),
            lease: Some(capture_frame),
        };

        // The source was resized: later frames get buffers of the new size.
        // Buffers already handed out, like this frame's, stay valid.
        if content.Width > 0
            && content.Height > 0
            && (content.Width != self.pool_size.Width || content.Height != self.pool_size.Height)
        {
            self.pool
                .Recreate(
                    &self.device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    POOL_BUFFERS,
                    content,
                )
                .map_err(|error| classify("resize frame pool", error))?;
            self.pool_size = content;
        }
        Ok(Some(frame))
    }
}

impl Drop for WgcSession {
    fn drop(&mut self) {
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.item.RemoveClosed(self.closed_token);
        stop_waiting_for_border(&self.session);
        // Closing in this order stops delivery before the buffers are freed.
        let _ = self.session.Close();
        let _ = self.pool.Close();
        // Only the wrapper made for this session, not the shared device.
        let _ = self.device.Close();
    }
}

/// Closes a frame pool unless it was handed on.
struct PoolGuard(Option<Direct3D11CaptureFramePool>);

impl PoolGuard {
    fn get(&self) -> &Direct3D11CaptureFramePool {
        self.0.as_ref().expect("the pool is only taken by release")
    }

    fn release(mut self) -> Direct3D11CaptureFramePool {
        self.0.take().expect("the pool is only taken by release")
    }
}

impl Drop for PoolGuard {
    fn drop(&mut self) {
        if let Some(pool) = self.0.take() {
            let _ = pool.Close();
        }
    }
}

/// How often a window that is there is offered to the capture service.
const ITEM_ATTEMPTS: u32 = 4;

/// The system's name for a source. A window the compositor has not shown yet
/// is refused although it exists, for example right after an application
/// opened it. It gets a few more frames to appear before it counts as
/// refused.
fn capture_item(target: CaptureTarget) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .context("get capture interop")?;
    let mut attempt = 1;
    loop {
        // SAFETY: plain COM calls. An invalid handle makes them fail, which
        // is reported as a lost source.
        let item = unsafe {
            match target {
                CaptureTarget::Monitor(monitor) => interop.CreateForMonitor(monitor),
                CaptureTarget::Window(window) => interop.CreateForWindow(window),
            }
        };
        let error = match item {
            Ok(item) => return Ok(item),
            Err(error) => error,
        };
        let may_appear = match target {
            CaptureTarget::Monitor(_) => false,
            // SAFETY: plain calls that take any handle value.
            CaptureTarget::Window(window) => unsafe {
                IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool()
            },
        };
        if !may_appear || attempt == ITEM_ATTEMPTS {
            tracing::debug!(%error, attempt, "the system refused a capture source");
            return Err(PlatformError::SourceLost);
        }
        attempt += 1;
        // SAFETY: no pointers are passed. Returns after the compositor's next
        // frame, at once when it is not running.
        let _ = unsafe { DwmFlush() };
    }
}

fn size_of_pool(size: SizeInt32) -> PixelSize {
    PixelSize::new(
        u32::try_from(size.Width).unwrap_or(0),
        u32::try_from(size.Height).unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn capture_support_can_be_queried() {
        // The answer depends on the machine; the call itself must not fail.
        let _ = super::is_capture_supported();
    }
}
