# Progress

One short entry per phase, newest first. Details are in the pull requests.

## Phase 1M: macOS capture and rendering proof (done)

- `ulo-platform-macos`: ScreenCaptureKit capture of a display or window, a borderless
  non-activating `NSPanel` with a `CAMetalLayer`, and the path between them. A frame stays one
  IOSurface from capture to screen; nothing is copied or sent through IPC.
- Cropping and scaling in the one render pass, drop-instead-of-queue backpressure, hidden
  overlays that cost nothing, explicit Screen Recording permission (never requested implicitly),
  own windows excluded from display capture.
- A synthetic frame source that feeds the same path without any permission, and the example
  `cargo run -p ulo-platform-macos --example live_overlay`.
- `ulo-bench` scenarios for macOS and the baseline `crates/ulo-bench/baselines/macos-arm64.json`,
  checked on every pull request.
- Tests on the macOS runner: pixel-exact render, crop and scale; drawable read-back; a live
  60 FPS stream; one source into several overlays; 100 sessions opened and closed; real display capture.
- Decisions are in [ARCHITECTURE.md](ARCHITECTURE.md#macos-decisions-phase-1m).

**Known leak, open.** Closing an overlay that has shown at least one frame leaves about one
buffer of the overlay's size allocated: 0.5 MB for 480x270, so about 8 MB for a 1080p overlay.
GPU memory as Metal reports it does not grow. Six diagnostic runs on the CI runner ruled out
the length of the stream, a pause or hiding before closing, the presented handlers, detaching
the layer, and swapping in a one-pixel drawable before closing. An overlay that never shows a
frame leaves nothing. It may be specific to the runner's virtual display, which also never
reports presentation times; that can only be settled on a real Mac. Until then Phase 4 should
keep closed overlay panels in a pool and reuse them instead of destroying them, which avoids
the leak either way, and Phase 13 must measure it on hardware. The `session_churn_100`
baseline records the leak so it cannot grow unnoticed.

**Proven on the CI runner:** the GitHub macOS runner already has Screen Recording permission,
so real ScreenCaptureKit display capture into an overlay runs there, as well as generated frames.

**Not proven, for the real-device pass in Phase 13:**
- Speed and smoothness on real hardware. The runner has a virtual display and a paravirtual
  GPU, and stalls for tens to hundreds of milliseconds at random, so timing tolerances in the
  baseline are wide.
- When a frame is actually lit on screen. The runner does not report presentation times, so
  latency is measured to the end of GPU work.
- The permission-denied path against the real system (the runner cannot be made to refuse).
- Window capture of a real application, several displays, Retina scale, HDR and wide colour.

**For later phases:**
- Phase 4 holds a `LiveActivity` while any overlay is live, creates the overlay before starting
  its capture (needed for self-exclusion), and paces anything with dispatch timers, not sleeps.
- Phase 4 turns `capture::CaptureSession`, `OverlayPanel` and `OverlayPresenter` into the
  platform traits. Recovery when a source disappears is reported (`SourceUnavailable`) but not yet handled.
- Phase 5 owns coordinate mapping across mixed-scale displays and HDR sources.
- Processes without Tauri's event loop (tests, tools) must drain autorelease pools themselves; see `standalone.rs`.

## Phase 1W: Windows capture and rendering proof (done)

- `ulo-platform-windows` captures monitors and windows with Windows Graphics Capture and shows
  the frames in a borderless always-on-top window through a Direct3D 11 flip-model swap chain
  and DirectComposition. A frame stays a GPU texture from capture to present. Crop and scaling
  happen in the one draw call. The decisions are in [ARCHITECTURE.md](ARCHITECTURE.md).
- A synthetic frame source, pixel-correctness tests (pattern in, swap chain read back),
  end-to-end capture tests (a window with known pixels is captured and followed to the
  overlay), source-closed detection, and a cleanup test of 100 start and stop cycles.
- Real capture works on the GitHub Windows runner, so all of this runs in CI, not only the
  synthetic path. The runner has no GPU: Direct3D and the desktop compositor run in software.
- Windows scenarios for `ulo-bench` and the baseline `crates/ulo-bench/baselines/windows-x64.json`.
  Baseline on the hosted runner (debug build, software rendering): idle 0.00 % CPU; synthetic
  1080p source at 60 FPS shown at 49 FPS with 6.5 ms median latency and 12 % CPU; real window
  capture of a 720p window at 37 FPS with 10 ms median latency and 10 % CPU; 50 create and
  destroy cycles grow memory by 0.09 MB. The frame rates are capped by the runner's software
  compositor, and the CPU figure is the cost of drawing in software.

**Found on the way, for later phases:**
- Windows keeps one connection to its capture service (an "ALPC Port" handle) open for every
  capture session ever started, also after the session is closed correctly. It is outside
  our control. The cleanup test allows exactly that and nothing else. Phase 4 already shares
  one session per source, which keeps the number small; Phase 12 should confirm it on real hardware.
- Windows reports process CPU time sampled at its clock tick, which is useless for work that
  runs a few milliseconds per frame (1 %, 9 % and 20 % for the same run). The benchmark
  counts processor cycles instead. Later performance work must use the same measure.
- Dragging an overlay with the system's own move loop stops it rendering until the mouse
  button is released. Phase 5 has to move the window from mouse messages itself.
- A window with the overlay styles (tool window, no activation) cannot itself be captured by
  Windows Graphics Capture. That is welcome for overlays, and it means source lists in Phase 4
  must expect some windows to be refused.
- Not provable on hosted runners, listed for the real-device pass in Phase 13: frame rate and
  latency on a real GPU and display, video memory use, mixed-DPI monitors, DRM-protected
  content, behaviour when the GPU device is lost.
## Phase 3: Persistence and settings (done)

- Schema versions 2 to 5: `layouts`, `layout_items`, `overlays` (working session), `shortcuts`, `license`.
- Typed repositories in `ulo-storage` for settings, layouts, session overlays, shortcuts and the license key.
- `Settings` model with defaults and validation in `ulo-core`; commands `settings_get`,
  `settings_update`, `settings_reset`, `storage_status` and `storage_acknowledge_recovery`, with wrappers in `src/ipc/commands.ts`.
- Backup before a schema upgrade, recovery from a damaged file, and an in-memory fallback so the app always starts.
- Tests: upgrade from every earlier schema version with data, round trips for each repository, damaged-file recovery.

**For later phases:**
- Phases 4 and 5 define the overlay configuration type. Storage takes any serde type, see ARCHITECTURE.md.
- Phase 6 shows the `storage_status` result to the user, then calls `storage_acknowledge_recovery`, and builds the Settings screen on the settings commands.
- Phase 7 applies `launchAtStartup`, `startMinimized` and `closeToTray`, and owns shortcut defaults and accelerator spelling.
- Phase 8 uses `layouts()` and applies `restoreLastLayout`. Phase 9 verifies the key kept by `license()`.
- Phase 11 applies `checkForUpdates`.
- The draft `Settings` in `src/ipc/models.ts` differs from the real one (`theme` is `appearance`,
  `captureScale` is `resolutionScalePercent`). Phase 6 switches the settings store to the generated type.

## Phase 2: App shell and design system (done)

- Sidebar navigation and routing for the six screens, each with empty states. `Ctrl` / `Cmd` + `1` to `6` switches screens.
- Design tokens for light, dark and system appearance, and the reusable components in `src/components/ui`.
- Zustand stores and the typed event pattern for Rust-to-frontend updates (see [ARCHITECTURE.md](ARCHITECTURE.md#frontend)).
- Screens run on local state and draft types in `src/ipc/models.ts` until the native side exists. Settings are kept in the webview's local storage for now.
- Component, navigation and screen tests, with accessibility assertions on every component.

**For later phases:** Phase 6 replaces the draft types and local store actions with IPC, and moves settings to the storage commands. Phase 7 owns the final shortcut format and default key choices; the ones here are placeholders.

## Phase 0: Foundation (done)

- Cargo workspace with `ulo-core`, `ulo-storage`, `ulo-platform-windows`, `ulo-platform-macos` and the Tauri app in `src-tauri`.
- React + TypeScript + Tailwind frontend that shows app details fetched over typed IPC.
- SQLite storage with the migration harness and a settings table.
- Tests on both sides, lint, format, license policy checks.
- CI on Windows x64 and macOS ARM64, pull requests only.
- The full plan: [PLAN.md](PLAN.md).

**Next:** Phases 1 (tracks 1W and 1M), 2 and 3 can all start now and run at the same time.
