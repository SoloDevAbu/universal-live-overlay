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

## Decisions made in Phase 1

### macOS (Phase 1M)

- **ScreenCaptureKit binding: `objc2-screen-capture-kit`**, not the `screencapturekit` crate.
  It is generated from Apple's headers, so it covers the whole API and follows new macOS
  releases; it is the same `objc2` family Tauri already brings in, so AppKit, Metal, Core
  Media and IOSurface objects pass between crates without conversion; and it adds no Swift
  bridge or build-time toolchain. The cost is that calls are `unsafe` and need our own safe
  wrapper, which is `ulo_platform_macos::capture`.
- **Overlay window: a borderless, non-activating `NSPanel`** at the floating level, with a
  layer-hosting content view whose layer is a `CAMetalLayer`. A panel never takes keyboard
  focus from the application the user is working in. It joins all Spaces and sits beside
  full-screen applications.
- **Frame path.** ScreenCaptureKit delivers an IOSurface. `newTextureWithDescriptor:iosurface:plane:`
  wraps it as a Metal texture that shares the same memory, one render pass draws it into the
  layer's drawable, and the drawable is presented. No pixel is copied or touched by the CPU.
  Cropping is a texture-coordinate rectangle in the same pass, so it costs nothing extra.
- **Threads.** Frames are drawn on the thread that delivers them (ScreenCaptureKit's sample
  queue), not on the main thread, so a busy UI cannot stall an overlay. AppKit objects stay on
  the main thread; the presenter only uses the thread-safe `nextDrawable`.
- **Backpressure: drop, never queue.** At most two frames are in flight per overlay. A frame
  arriving while the GPU or display is behind is dropped, so latency cannot build up and the
  capture thread never blocks.
- **Scheduling.** An overlay utility is rarely the frontmost application, and macOS throttles
  background processes. While an overlay is live the application holds a `LiveActivity`
  (no App Nap, no timer coalescing), and the threads and queues that deliver frames run at
  the user-interactive class. Measured on the CI runner: without the thread class a 16 ms
  timer fired about every 43 ms. The activity is dropped when no overlay is live.
- **Hidden overlays cost nothing.** A frame for a hidden or closing overlay is skipped before
  any GPU work. When the system is slow to hand out a drawable (covered window, sleeping
  display) the presenter backs off for half a second instead of waiting on every frame.
- **Closing.** A panel first stops its presenters, waits (bounded) for frames still on the
  GPU, then closes. Timing statistics keep a fixed window of recent frames, so a long-running
  overlay does not grow.
- **Surface reuse.** A frame marks its IOSurface "in use" until the GPU has finished with it,
  which keeps ScreenCaptureKit from recycling a surface that is still being read.
- **Pixels and colour.** BGRA 8-bit, non-sRGB formats from capture to drawable, so bytes pass
  through unchanged (verified pixel-exact in tests). HDR and wide-colour sources are not
  handled yet and are a Phase 5 question.
- **Opacity** is the window's alpha, applied by the window server, not a per-pixel blend.
- **Scale (Retina).** Windows are placed in points; the layer's drawable is sized in pixels
  from the window's backing scale factor. Mapping to `ulo-core`'s pixel coordinates across
  mixed-scale displays is Phase 5.
- **Self-capture.** A display capture excludes this application's own windows through the
  content filter. This only works once the application owns a window, so an overlay is created
  before its capture starts.
- **Shader** is compiled from source once at start-up. This avoids needing Xcode's Metal
  compiler in the build; precompiling is an option if start-up time ever shows it.
- **Permission.** Nothing asks for Screen Recording implicitly. `capture::has_permission`
  only reads the state, every capture call fails with `PermissionDenied` instead of prompting,
  and `capture::request_permission` is the single explicit request, for the onboarding flow.

## Decisions still open

The platform trait shapes (Phase 4).
