# Architecture

## Layers

```
React frontend (src/)
   │  typed commands and events only, never video frames
Tauri app shell (src-tauri/)           thin adapters, tray, shortcuts
   │
   ├── ulo-core                        platform-independent logic and IPC types
   ├── ulo-storage                     SQLite, migrations
   ├── ulo-platform-windows            WGC + Direct3D 11 + Win32   (cfg windows)
   └── ulo-platform-macos              ScreenCaptureKit + Metal    (cfg macos)
```

Rules:

- `ulo-core` depends on no OS API, on Tauri or on the database. Everything else may depend on it.
- Platform crates never depend on each other, on Tauri or on storage. They are empty on other systems.
- `src-tauri/src/platform.rs` is the only place that picks a platform implementation.
- `src-tauri` holds no domain logic. A command converts arguments, calls a crate, converts the result.
- Linux is not a supported system. The workspace still compiles there, with capture reported
  as unavailable, so development and tests can run on cloud machines.

## The frame path

Live frames never leave the native side. A captured frame is a GPU texture that is cropped,
scaled and presented by the platform crate into a native overlay window. The webview is used
for the main window's UI only and is told about overlays through small state events.

Overlay windows are native windows owned by the platform crate, not webviews, so an overlay
costs one swap chain rather than a browser process.

## IPC contract

- Types that cross the boundary live in `ulo_core::ipc` and derive `ts_rs::TS`.
- `cargo test -p ulo-core` writes their TypeScript to `src/ipc/bindings/`. The files are
  committed, and CI fails when they differ from the Rust types.
- `src/ipc/commands.ts` has one typed wrapper per command. Components never call `invoke` directly.
- Every command returns `Result<T, CommandError>`. `code` is stable for the frontend to match
  on. `message` is for people and never contains window titles or screen content.

## Storage

One SQLite file in the app data directory, opened in WAL mode. Migrations are numbered SQL
files in `crates/ulo-storage/migrations/` and are append-only: a shipped migration is never
edited. Only configuration is stored, never captured frames.

## Error handling and logging

Library crates return typed errors (`thiserror`). Commands map them to `CommandError` and log
the detail with `tracing`. Logs must not contain window titles, screen content or personal data.

## Decisions still open

Made in the phase that has the evidence, then recorded here: the ScreenCaptureKit binding and
the macOS overlay window type (Phase 1M), the platform trait shapes (Phase 4).

## Windows decisions (Phase 1W)

- **Overlay window.** A borderless `WS_POPUP` window with `WS_EX_NOREDIRECTIONBITMAP`,
  `WS_EX_TOPMOST`, `WS_EX_TOOLWINDOW` and `WS_EX_NOACTIVATE`: always on top, no taskbar button,
  never takes focus, and has no surface of its own.
- **Presentation.** A flip-model swap chain made with `CreateSwapChainForComposition`
  (premultiplied alpha) and shown in the window by a DirectComposition visual. Chosen over a
  swap chain bound to the window because the compositor then blends per-pixel alpha, which
  Phase 5 needs for opacity, rounded corners and shadows, without a layered window or a copy.
- **Presenting never blocks.** The swap chain is created waitable with a frame latency of 1:
  it signals a handle when it can take a frame. The overlay thread waits on that handle
  together with the source's, draws only when the swap chain is ready, and meanwhile keeps
  the newest frame and drops older ones. So the thread never sleeps inside `Present`, many
  overlays can share it, no frame is drawn only to be queued, and latency stays under one refresh.
- **One device for everything.** `GpuDevice` holds the Direct3D 11 device, the composition
  device, the shaders and the sampler. Capture sessions and overlays share it, so a captured
  texture is drawn directly. It prefers a real GPU and falls back to WARP, the software renderer.
- **Capture.** Windows Graphics Capture with a free-threaded frame pool of two buffers. The
  frame-arrived callback only signals an event; the overlay thread fetches the newest frame
  and drops older ones. A pool nobody drains is full after two frames and then costs nothing,
  which is how hidden and frozen overlays will stop work in Phase 4.
- **Overlay thread.** Windows and drawing live on one thread that sleeps in
  `MsgWaitForMultipleObjectsEx` on the sources' wake handles and the message queue. Nothing polls.
- **Scaling and cropping** happen in one draw call: a full-window triangle whose texture
  coordinates are the crop rectangle. There is no intermediate texture.
- **Shaders** are two small HLSL functions compiled once per device at start-up with the
  system's `d3dcompiler_47.dll`. Precompiled bytecode would need the Windows SDK on every build
  machine; revisit only if Phase 12 measures a start-up cost.
- **DPI.** The platform crate works in physical pixels only. Creating its first window switches
  the overlay thread to per-monitor-v2 awareness for good, so the system never bitmap-scales
  an overlay or the sizes it reports for one, whatever the executable's manifest says. On
  `WM_DPICHANGED` the window takes the rectangle the system suggests. Conversion between
  logical and physical units belongs to `ulo-core` and the UI.
- **Resizing.** The swap chain is resized when the next frame is drawn. A capture delivers no
  frame while its source is unchanged, so until then the picture already on screen is
  stretched to the new window size with a composition transform.
- **Dragging is not built yet.** Letting the system drag the window (`HTCAPTION`) runs its
  modal move loop, which stops the overlay thread from rendering until the button is
  released. Phase 5 must move the window from mouse messages itself.
- **Self-capture.** Overlay windows set `WDA_EXCLUDEFROMCAPTURE`, so an overlay of a monitor
  does not show itself. The same call is the basis of privacy mode in Phase 5.
- **Capture border and cursor.** The yellow border is switched off where the system allows
  (Windows 11); Windows 10 always draws it. Cursor capture is an option per session.
- **Latency figure.** "Capture to present" is the time from the frame's system timestamp to
  `Present` returning. Time until the pixels are lit cannot be measured without real hardware.
