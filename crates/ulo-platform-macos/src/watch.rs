//! Learns that the displays changed or that the Mac woke up.

use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, Message};
use objc2_app_kit::{
    NSApplicationDidChangeScreenParametersNotification, NSWorkspace, NSWorkspaceDidWakeNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSNotificationName};

/// How long after the system's word the change is acted on: the window
/// server first moves windows around itself.
const SETTLE: Duration = Duration::from_millis(500);

type Observer = Retained<ProtocolObject<dyn NSObjectProtocol>>;

/// Calls back on the main thread some time after every change, until it is
/// dropped. Belongs to the main thread.
pub(crate) struct DesktopWatch {
    observers: Vec<(Retained<NSNotificationCenter>, Observer)>,
}

impl DesktopWatch {
    pub(crate) fn new(
        _mtm: MainThreadMarker,
        changed: impl Fn(MainThreadMarker) + Send + Sync + 'static,
    ) -> Self {
        let changed = Arc::new(changed);
        // SAFETY: both names are constants of AppKit, which is loaded.
        let sources: [(_, &NSNotificationName); 2] = unsafe {
            [
                (
                    NSNotificationCenter::defaultCenter(),
                    NSApplicationDidChangeScreenParametersNotification,
                ),
                // Sleep and wake have a notification center of their own.
                (
                    NSWorkspace::sharedWorkspace().notificationCenter(),
                    NSWorkspaceDidWakeNotification,
                ),
            ]
        };
        let observers = sources.map(|(center, name)| {
            let changed = changed.clone();
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                let changed = changed.clone();
                let act = move || {
                    if let Some(mtm) = MainThreadMarker::new() {
                        changed(mtm);
                    }
                };
                let when = DispatchTime::try_from(SETTLE).unwrap_or(DispatchTime::NOW);
                let _ = DispatchQueue::main().after(when, act);
            });
            // SAFETY: the block may run on any thread: what it holds is
            // `Send` and `Sync`, and it only queues work for the main thread.
            let observer = unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            };
            (center, observer)
        });
        Self {
            observers: observers.into(),
        }
    }
}

impl Drop for DesktopWatch {
    fn drop(&mut self) {
        for (center, observer) in self.observers.drain(..) {
            let observer: &ProtocolObject<dyn NSObjectProtocol> = &observer;
            // SAFETY: the observer is what this center returned.
            unsafe { center.removeObserver(observer.retain().as_ref()) };
        }
    }
}
