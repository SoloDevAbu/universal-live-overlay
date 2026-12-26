//! TEMPORARY diagnostic, removed before merge: finds which handles a capture
//! cycle leaves behind on the CI runner.
#![cfg(windows)]

mod support;

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use support::SourceWindow;
use ulo_platform_windows::overlay::pump_messages;
use ulo_platform_windows::{
    AdapterPreference, CaptureOptions, CaptureTarget, FrameSource, GpuDevice, Overlay,
    OverlayConfig, PixelSize, SyntheticPattern, SyntheticSource, WgcSession, WindowRect,
};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface, factory};

fn handle_types() -> BTreeMap<String, i64> {
    support::handle_census()
        .into_iter()
        .map(|(kind, count)| (kind, i64::from(count)))
        .collect()
}

fn out(text: &str) {
    let _ = writeln!(std::io::stdout(), "PROBE {text}");
}

fn settle(gpu: &GpuDevice) {
    pump_messages();
    // SAFETY: plain COM call on the owning thread.
    unsafe { gpu.context().Flush() };
    std::thread::sleep(Duration::from_millis(400));
    pump_messages();
}

fn probe(name: &str, gpu: &GpuDevice, mut cycle: impl FnMut()) {
    for _ in 0..5 {
        cycle();
    }
    settle(gpu);
    let before = handle_types();
    for _ in 0..30 {
        cycle();
    }
    settle(gpu);
    let after = handle_types();
    let mut delta = Vec::new();
    for (kind, count) in &after {
        let change = count - before.get(kind).copied().unwrap_or(0);
        if change != 0 {
            delta.push(format!("{kind}{change:+}"));
        }
    }
    out(&format!(
        "{name}: {}",
        if delta.is_empty() {
            "no change".to_owned()
        } else {
            delta.join(" ")
        }
    ));
}

fn winrt_device(gpu: &GpuDevice) -> IDirect3DDevice {
    let dxgi: IDXGIDevice = gpu.device().cast().expect("dxgi");
    // SAFETY: live device.
    unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
        .expect("wrap")
        .cast()
        .expect("cast")
}

fn raw_cycle(gpu: &GpuDevice, window: &SourceWindow, frames: bool, closed: bool, close: bool) {
    raw_cycle_with(gpu, window, frames, closed, close, false, false);
}

#[allow(clippy::too_many_arguments)]
fn raw_cycle_with(
    gpu: &GpuDevice,
    window: &SourceWindow,
    frames: bool,
    closed: bool,
    close: bool,
    border: bool,
    cursor: bool,
) {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().expect("interop");
    // SAFETY: live window.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(window.hwnd) }.expect("item");
    let device = winrt_device(gpu);
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        2,
        item.Size().expect("size"),
    )
    .expect("pool");
    let frame_token = frames.then(|| {
        pool.FrameArrived(
            &TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(|_, _| Ok(())),
        )
        .expect("frames")
    });
    let closed_token = closed.then(|| {
        item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(|_, _| Ok(())))
            .expect("closed")
    });
    let session = pool.CreateCaptureSession(&item).expect("session");
    if border {
        let _ = session.SetIsBorderRequired(false);
    }
    if cursor {
        let _ = session.SetIsCursorCaptureEnabled(true);
    }
    session.StartCapture().expect("start");
    window.repaint();
    std::thread::sleep(Duration::from_millis(30));
    if let Some(token) = frame_token {
        let _ = pool.RemoveFrameArrived(token);
    }
    if let Some(token) = closed_token {
        let _ = item.RemoveClosed(token);
    }
    if close {
        let _ = session.Close();
        let _ = pool.Close();
    }
}

#[test]
fn probe_handles() {
    let gpu = GpuDevice::new(AdapterPreference::Auto).expect("device");
    out(&format!("adapter {:?}", gpu.kind()));
    let window = SourceWindow::show();
    let target = CaptureTarget::Window(window.hwnd);
    let rect = WindowRect {
        x: 60,
        y: 60,
        width: 320,
        height: 180,
    };

    probe("winrt device only", &gpu, || drop(winrt_device(&gpu)));
    probe("raw, no handlers", &gpu, || {
        raw_cycle(&gpu, &window, false, false, true)
    });
    probe("raw, frame handler", &gpu, || {
        raw_cycle(&gpu, &window, true, false, true)
    });
    probe("raw, closed handler", &gpu, || {
        raw_cycle(&gpu, &window, false, true, true)
    });
    probe("raw, border call", &gpu, || {
        raw_cycle_with(&gpu, &window, false, false, true, true, false)
    });
    probe("raw, cursor call", &gpu, || {
        raw_cycle_with(&gpu, &window, false, false, true, false, true)
    });
    probe("raw, no Close calls", &gpu, || {
        raw_cycle(&gpu, &window, false, false, false)
    });
    probe("session start and drop", &gpu, || {
        drop(WgcSession::start(&gpu, target, CaptureOptions::default()).expect("start"));
    });
    probe("session with one frame", &gpu, || {
        let mut session =
            WgcSession::start(&gpu, target, CaptureOptions::default()).expect("start");
        window.repaint();
        support::wait_for_wake(&session, Duration::from_millis(500));
        drop(session.next_frame());
    });
    probe("session in overlay", &gpu, || {
        let session = WgcSession::start(&gpu, target, CaptureOptions::default()).expect("start");
        let mut overlay = Overlay::new(&gpu, session, OverlayConfig::new(rect)).expect("overlay");
        window.repaint();
        support::wait_for_wake(overlay.source(), Duration::from_millis(500));
        overlay.render_next().expect("render");
    });

    let ports = |types: &BTreeMap<String, i64>| types.get("ALPC Port").copied().unwrap_or(0);
    out(&format!("ALPC ports now: {}", ports(&handle_types())));
    std::thread::sleep(Duration::from_secs(40));
    pump_messages();
    out(&format!(
        "ALPC ports after 40 s idle: {}",
        ports(&handle_types())
    ));

    // Pacing on this machine, with and without waiting for the screen refresh.
    for sync_interval in [1u32, 0] {
        let source = SyntheticSource::new(
            &gpu,
            PixelSize::new(1920, 1080),
            60,
            SyntheticPattern::MovingBar,
        )
        .expect("source");
        let config = OverlayConfig {
            sync_interval,
            ..OverlayConfig::new(rect)
        };
        let mut overlay = Overlay::new(&gpu, source, config).expect("overlay");
        let mut frames = 0u32;
        let mut latency = Duration::ZERO;
        overlay
            .run_for(Duration::from_secs(2), |presented| {
                frames += 1;
                latency += presented.latency();
            })
            .expect("run");
        out(&format!(
            "synthetic sync {sync_interval}: {frames} frames in 2 s, mean latency {:?}",
            latency / frames.max(1)
        ));
    }
    let session = WgcSession::start(&gpu, target, CaptureOptions::default()).expect("start");
    let mut overlay = Overlay::new(&gpu, session, OverlayConfig::new(rect)).expect("overlay");
    let mut frames = 0u32;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        window.repaint();
        if support::wait_for_wake(overlay.source(), Duration::from_millis(5))
            && overlay.render_next().expect("render").is_some()
        {
            frames += 1;
        }
    }
    out(&format!(
        "window capture with constant repaint: {frames} frames in 2 s"
    ));
}
