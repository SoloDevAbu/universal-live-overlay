//! Resource cleanup of the engine backend: overlays are created on a shared
//! capture and closed again many times, and the process must end up where
//! it began, apart from what Windows itself keeps per capture session.
//!
//! One test per process, so nothing else changes the counters being compared.
#![cfg(windows)]

mod support;

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use support::rig::{PATIENCE, Rig, capture_available};
use support::{SourceWindow, handle_census};
use ulo_core::Rect;
use ulo_platform_windows::metrics::ProcessSnapshot;

const CYCLES: u32 = 40;
const WARM_UP_CYCLES: u32 = 8;
/// Slack per kind of kernel object for what the system does on its own
/// account, such as starting and retiring thread pool threads. A leak of one
/// object per cycle is 40.
const HANDLE_SLACK: u32 = 12;
const USER_OBJECT_SLACK: u32 = 4;
const MEMORY_SLACK_BYTES: u64 = 24 * 1024 * 1024;
/// Windows keeps one connection to its capture service for every capture
/// session ever started (see `tests/cleanup.rs`). A cycle starts one.
const SYSTEM_PORT_KIND: &str = "ALPC Port";

#[derive(Debug)]
struct Counters {
    process: ProcessSnapshot,
    handles: BTreeMap<String, u32>,
}

fn settle(rig: &mut Rig) -> Counters {
    rig.run_for(Duration::from_millis(400), || {});
    Counters {
        process: ProcessSnapshot::take().expect("snapshot"),
        handles: handle_census(),
    }
}

/// Two overlays on one window, each shows a frame, both are closed.
fn cycle(rig: &mut Rig, window: &SourceWindow) {
    let first = rig.overlay_of(window, Rect::new(600, 60, 320, 180)).id;
    let second = rig.overlay_of(window, Rect::new(620, 260, 240, 180)).id;
    let drawn = rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.presented(first) >= 1 && rig.presented(second) >= 1,
    );
    assert!(drawn, "both overlays draw a frame");
    assert_eq!(rig.engine.close_all(), 2);
}

#[test]
fn overlays_on_a_shared_capture_leave_nothing_behind() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    for _ in 0..WARM_UP_CYCLES {
        cycle(&mut rig, &window);
    }
    let before = settle(&mut rig);
    for _ in 0..CYCLES {
        cycle(&mut rig, &window);
    }
    let after = settle(&mut rig);

    let stats = rig.stats();
    assert_eq!(
        stats.sessions_started,
        u64::from(WARM_UP_CYCLES + CYCLES),
        "one capture per cycle, shared by both overlays"
    );
    assert_eq!(
        stats.surfaces_built, 2,
        "every later overlay reused a window"
    );
    assert_eq!((stats.live_sessions, stats.live_surfaces), (0, 0));

    let changes: Vec<String> = after
        .handles
        .iter()
        .filter_map(|(kind, &count)| {
            let change =
                i64::from(count) - i64::from(before.handles.get(kind).copied().unwrap_or(0));
            (change != 0).then(|| format!("{kind} {change:+}"))
        })
        .collect();
    // Written straight to the log, where the harness shows it for passing
    // tests too: the counts are worth seeing on every run.
    let _ = writeln!(
        std::io::stdout(),
        "engine backend, {CYCLES} cycles: handle changes [{}], private bytes {} -> {}",
        changes.join(", "),
        before.process.private_bytes,
        after.process.private_bytes
    );
    for (kind, &count) in &after.handles {
        let started_with = before.handles.get(kind).copied().unwrap_or(0);
        let allowed = if kind == SYSTEM_PORT_KIND { CYCLES } else { 0 };
        assert!(
            count <= started_with + allowed + HANDLE_SLACK,
            "{kind} handles grew from {started_with} to {count}"
        );
    }
    let (before, after) = (&before.process, &after.process);
    assert!(
        after.user_objects <= before.user_objects + USER_OBJECT_SLACK,
        "window objects grew from {} to {}",
        before.user_objects,
        after.user_objects
    );
    assert!(
        after.private_bytes <= before.private_bytes + MEMORY_SLACK_BYTES,
        "private memory grew from {} to {} bytes",
        before.private_bytes,
        after.private_bytes
    );
}
