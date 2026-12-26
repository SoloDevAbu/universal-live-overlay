//! Owned kernel handles used to wake the overlay thread.

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, SetEvent,
    SetWaitableTimer, TIMER_ALL_ACCESS,
};

use crate::error::{Context, Result};

/// A kernel handle that is closed when dropped.
#[derive(Debug)]
pub(crate) struct OwnedHandle(HANDLE);

// SAFETY: event and timer handles may be used from any thread.
unsafe impl Send for OwnedHandle {}
// SAFETY: as above; every operation on them is thread-safe in the kernel.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Takes ownership of `handle`, which must be open and not owned elsewhere.
    pub(crate) fn new(handle: HANDLE) -> Self {
        Self(handle)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// An auto-reset event: one wait is released per `set`.
#[derive(Debug)]
pub(crate) struct WakeEvent(OwnedHandle);

impl WakeEvent {
    pub(crate) fn new() -> Result<Self> {
        // SAFETY: no pointers are passed.
        let handle = unsafe { CreateEventW(None, false, false, None) }.context("create event")?;
        Ok(Self(OwnedHandle(handle)))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0.raw()
    }

    pub(crate) fn set(&self) {
        // SAFETY: the handle is a live event.
        let _ = unsafe { SetEvent(self.0.raw()) };
    }
}

/// A one-shot timer that is armed again for every tick. It costs nothing
/// while it is not armed.
#[derive(Debug)]
pub(crate) struct WakeTimer(OwnedHandle);

impl WakeTimer {
    pub(crate) fn new() -> Result<Self> {
        // High-resolution timers exist since Windows 10 1803. Without them a
        // timer is only as fine as the system tick, about 15 ms.
        // SAFETY: no pointers are passed.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .or_else(|_| {
            // SAFETY: as above.
            unsafe { CreateWaitableTimerExW(None, None, Default::default(), TIMER_ALL_ACCESS.0) }
        })
        .context("create timer")?;
        Ok(Self(OwnedHandle(handle)))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0.raw()
    }

    /// Signals the timer once, `delay` from now.
    pub(crate) fn arm(&self, delay: Duration) -> Result<()> {
        let ticks = i64::try_from(delay.as_nanos() / 100).unwrap_or(i64::MAX);
        // A negative due time is relative to now.
        let due = -ticks.max(0);
        // SAFETY: `due` outlives the call and the handle is a live timer.
        unsafe { SetWaitableTimer(self.0.raw(), &due, 0, None, None, false) }.context("arm timer")
    }
}
