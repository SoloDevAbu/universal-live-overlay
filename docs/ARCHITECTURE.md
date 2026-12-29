# Architecture

## Layers

```
React frontend (src/)
   │  typed commands and events only, never video frames
Tauri app shell (src-tauri/)           thin adapters, tray, shortcuts
   │
   ├── ulo-core                        platform-independent logic and IPC types
   ├── ulo-storage                     SQLite, migrations
   ├── ulo-license                     checks license keys, offline
   ├── ulo-agent                       the channel to AI agents: helper, keys, MCP tools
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
- Every command that can fail returns `Result<T, CommandError>`. `code` is stable for the
  frontend to match on. `message` is for people and never contains window titles or screen content.
- Commands: `app_info`; `storage_status`, `storage_acknowledge_recovery`; `settings_get`,
  `settings_update`, `settings_reset`; `capture_status`, `capture_request_permission`,
  `input_request_permission`, `sources_list`; `overlay_list`, `overlay_create`, `overlay_update`, `overlay_close`;
  `license_status`, `license_activate`, `license_remove`; `overlay_recovery_candidates`,
  `overlay_reconnect`; `layouts_list`, `layout_save`, `layout_update`, `layout_rename`,
  `layouts_reorder`, `layout_delete`, `layout_details`, `layout_item_remove`, `layout_restore`,
  `layouts_left_closed`;
  `onboarding_needed`, `onboarding_finish`, `permission_settings_open`, `app_restart`,
  `logs_open`, `licenses_open`; `agents_status`, `agent_add`, `agent_remove`,
  `agent_consent_answer`, `agents_resume`; `update_status`, `update_check`, `update_download`, `update_install`.
  The shortcut and privacy commands are in their phases' sections.
- Events: `overlays:changed` carries every overlay after any of them changed,
  `layouts:changed` every layout, `updates:changed` how far an update is, and `agents:changed`
  the agents, what they did and the open question.

## Frontend

```
src/
  app/            shell (sidebar, routing, error boundary) and providers
  components/ui/  the design system: reusable, accessible components
  features/<x>/   one folder per screen
  stores/         Zustand stores, one per kind of data
  ipc/            the only place that talks to Rust: commands, events, bindings
  lib/            small pure helpers
  styles.css      design tokens for light and dark
```

- **Design tokens.** Colors are custom properties in `styles.css`, exposed as Tailwind names
  (`bg-surface`, `text-muted`, `border-border`). Components never use raw colors. The
  appearance is switched by the `data-theme` attribute on the root element; without it the
  system setting applies. `light-dark()` is not used, because macOS 14.0's WebKit lacks it.
- **Components.** Built on Radix UI primitives for keyboard and screen-reader behaviour, styled
  with Tailwind. Every control has an accessible name: icon-only buttons require a `label`.
- **State.** A store owns its data and is the only caller of IPC for it. Components read with
  a selector and call the store's actions; they hold only view state (which row is selected,
  whether a dialog is open).
- **Rust to frontend.** Rust owns the truth and emits a small event when it changes.
  `ipc/events.ts` lists every event with its payload type; a store subscribes once (in
  `app/AppProviders.tsx`) and replaces its copy. Components never listen to events.
- **Commands fail in the store.** A store action that asks the native side catches the
  failure, tells the user with a toast worded by `lib/errors.ts` (by error code, never with a
  window title) and resolves with whether it worked. What is shown always comes back from the
  native side: overlays through `overlays:changed`, settings as the answer of the command.
- **Settings** are owned by the database. A change shows at once and is then saved; only the
  answer to the newest request may replace what is shown, so a dragged slider does not jump.
  The appearance alone is also kept in the webview, as a hint for the first paint.
- **Sources** are asked for when the capture screen opens and on Refresh. There is no event
  for a changed source list.
- **The capture preview is a native overlay.** `features/capture/useNativePreview.ts` creates
  an ordinary click-through overlay and keeps its frame over the preview box (window position
  from `ipc/window.ts`, times the display scale). `PreviewController` works towards the newest
  wish with one engine call at a time. The preview is hidden while the main window is in the
  background, closed when the screen is left, and left out of every list of the user's
  overlays: read overlays with `useOverlayList()`, not `store.overlays`.
- **Database status.** `app/StorageNotice.tsx` shows a replaced database in a dialog and calls
  `storage_acknowledge_recovery` only when the user has answered it; a database that cannot be
  used stays visible as a banner for the session.
- **Without the native side.** `dev/fakeBackend.ts` answers every command from memory and
  emits the same events. Tests use it through `mockBackend()` in `test/render.tsx`, and the
  dev server uses it when opened with `?demo`. It is not part of a release build.
- **Focus.** After navigation, focus moves to the screen's heading. A dialog returns focus to
  the control that opened it. `Ctrl` / `Cmd` + `1` to `6` opens the screens.

- **Free and Pro.** `stores/license.ts` holds what the native side answered; until then
  everything counts as included, so a paying user sees no lock flash by. Components ask
  `useIncludes(feature)` and use `features/license`: `ProSettingRow` for a setting (with a way
  back to its default), `ProScreen` around a whole screen, `ProNotice` and `ProLink` elsewhere.
  They only explain; the native side is what refuses.

## Free, Pro and license keys (Phase 9)

- **One table.** `ulo_core::plan` says what each tier includes (`Tier::capabilities`) and has
  the rules that read it (`check_overlay_count`, `check_overlay`, `check_settings`,
  `check_shortcut`, `require`). Nothing else decides it. The license screen lists what the
  table answers, so moving a feature between tiers is a change of one line.
- **Rules only refuse switching something on.** What an overlay or a setting already has stays,
  and the way back to the default is always open. So hiding, closing, ending click-through and
  emergency recovery can never be refused, and taking a license off a device breaks nothing.
- **Where it is enforced.** The engine checks overlays (`Engine::set_plan`), so every way to
  create or change one is covered: commands, tray, shortcuts, a restored layout. The commands
  check settings and shortcuts. Features the engine does not know of ask
  `Licensing::require(Feature::...)`. A refusal is the error code `needsPro` with a sentence
  for the user.
- **The capture preview does not count.** It is created with `preview: true`; there is one at a
  time, it may show any source, and every list of the user's overlays leaves it out. Shortcuts
  do not touch it, except that an emergency closes it.
- **Snapping** is on by default and simply has no effect without Pro: the engine passes the
  snap distance to a drag only when the setting is on and the tier has it.
- **Keys** are signed with Ed25519 and checked by `ulo-license` with public keys built into the
  app (`trusted-keys.txt`). Nothing goes online. The database stores the text of the key and it
  is checked at every start, so editing the database unlocks nothing. The format, the tool that
  makes keys and what the owner has to do are in [LICENSING.md](LICENSING.md).

## Storage

One SQLite file in the app data directory, opened in WAL mode. Migrations are numbered SQL
files in `crates/ulo-storage/migrations/` and are append-only: a shipped migration is never
edited, and a test pins the content of each one. Only configuration is stored, never captured frames.

- **Repositories.** `Storage` owns the connection and hands out one small repository per kind
  of data: `settings()`, `layouts()`, `overlays()` (the working session), `shortcuts()`, `license()`.
- **Settings** are the `Settings` struct in `ulo_core::settings`, one database row per field.
  A new field needs a default and no migration. A stored value that is missing or no longer
  valid falls back to its default.
- **Overlay configurations** (in `overlays` and `layout_items`) are JSON documents. Their Rust
  type belongs to the overlay model, not to storage: the repositories are generic over it. A
  new overlay option is a new field with `#[serde(default)]`, not a migration. A document that
  cannot be read is skipped and counted, never fatal.
- **Shortcuts** store only what the user changed. Defaults live with the shortcut code.
  Accelerators must be passed in one canonical spelling, because uniqueness is checked as text.
- **Opening the file** (`Storage::open`):
  - older schema: the file is copied to `app.db.backup-v<version>` and then upgraded (2 backups kept);
  - damaged file: it is renamed to `app.db.corrupt-<time>` and a new database is created (3 kept).
    A marker file keeps this reported on every start until the user has been told;
  - newer schema, or any other failure: the file is left untouched and an error is returned.
- **The app always starts.** When the file cannot be used, `src-tauri` runs on an in-memory
  database for the session. The `storage_status` command tells the frontend, which must tell
  the user and then call `storage_acknowledge_recovery`.
- **Logging.** Log `StorageError::log_safe()`, never the error's own text: SQLite puts the
  database path, which contains the user name, into some messages.

## Error handling and logging

Library crates return typed errors (`thiserror`). Commands map them to `CommandError` and log
the detail with `tracing`. Logs must not contain window titles, screen content or personal data.
A log message is a fixed sentence plus codes, numbers and ids. Never log a source, an overlay's
or layout's name, a path, an address, or the text of an error that comes from outside.

The log file (`logging.rs`) is `app.log` in the app's log directory, at most 512 KB with one older
file beside it. It hears only the app's own crates, replaces the home directory with `~`, keeps
only the place of a panic and not its message, and stops a message after 20 repeats in ten
minutes. `nothing_personal_reaches_the_log` in `ipc_tests.rs` runs the commands with marked names
and searches the log for them; add new commands to it.

A panic unwinds, also in a release build. The threads that serve the user's actions and the
backend's events catch it, log it and go on, and a lock held by it is taken over. The overlay
thread on Windows cannot go on without its windows, so it ends the app instead; so does a panic
inside a call from the system. Nothing of the app outlives its process: windows, captures and
the webview's processes end with it, which the end-to-end test checks after a forced kill.
Every command runs in `guarded` (`commands.rs`), which answers a panic with the error `internal`:
Tauri would never answer at all.

## What the window may do

The webview is treated as the part most likely to go wrong. It has no access to files, the
network or other programs, and no secret.

- **Permissions.** `capabilities/default.json` grants only the calls `src/ipc` makes to Tauri
  itself: listening to events and reading the window's place, scale and focus. Plugins are used
  from Rust only. The app's own commands answer to its own pages alone.
- **Content security policy** (`tauri.conf.json`). Scripts come from the app only, nothing is
  embedded, submitted or framed, and the only connection is the IPC. Inline styles are allowed,
  because Radix positions menus and dialogs with them. The end-to-end test runs under this
  policy and fails when it blocks something.
- **Navigation.** `stay_on_own_pages` refuses any address that is not the app's own.
- **Commands** check what they are given (ranges, lengths, ids) and never take a path, an
  address or a program from the interface: what is opened is decided in Rust.
- **Input to other programs** (interactive mode) is refused for elevated programs, protected
  windows and the system's password and permission prompts, on both systems. Input the source
  has not taken is dropped when the mode ends.
- **From outside** come calls of AI agents (see [their section](#control-by-ai-agents-phase-14)),
  license keys (length limited, signature checked before anything is
  read), update packages (signed, with the version in the signature) and the database (a damaged
  one is set aside).

## macOS decisions (Phase 1M)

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
  (no App Nap, no timer coalescing), and frames are delivered on serial dispatch queues at the
  user-interactive class. Anything that paces frames uses a strict dispatch timer, never a
  sleeping thread: on the CI runner a 16 ms `thread::sleep` was up to 67 ms late at any thread
  class, while a strict timer was at most 1.6 ms late. The activity is dropped when no overlay
  is live; Phase 4's session manager owns it.
- **Hidden overlays cost nothing.** A frame for a hidden or closing overlay is skipped before
  any GPU work. When the system is slow to hand out a drawable (covered window, sleeping
  display) the presenter backs off for half a second instead of waiting on every frame.
- **Closing.** A panel first stops its presenters, waits (bounded) for frames still on the
  GPU, then closes. Timing statistics keep a fixed window of recent frames, so a long-running
  overlay does not grow. **Known leak:** each closed overlay that showed at least one frame
  leaves about one buffer of its own size allocated (see [PROGRESS.md](PROGRESS.md)).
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

## macOS backend (Phase 4M)

`ulo_platform_macos::MacBackend` implements the engine's platform contract on the Phase 1M code.

```
engine worker thread            capture thread, one per session
  MacBackend                      ScreenCaptureKit sample
    ├─ MacSession ── Hub ◄──────────┘  newest frame, pacing, drawing
    └─ MacSurface ── panel (main thread) + presenter (drawn from the hub)
```

- **The hub.** Every session has one. A frame arrives on the capture's thread, which decides
  for each connected overlay whether it is visible, not frozen and due by its own `FramePacer`,
  and hands the frame to that overlay's own serial queue to be drawn. An overlay still busy
  with the frame before drops the new one. One lock guards the list of overlays; it is never
  held while a frame is drawn or while waiting for another thread, so an overlay the system is
  slow to give a drawable (a covered window, a sleeping display) holds up neither the capture
  nor the other overlays of its source. This replaces Phase 1M's drawing on the capture thread.
- **The newest frame is kept.** ScreenCaptureKit sends nothing while a source stands still, so
  an overlay that joins such a source, comes back from hidden or frozen, or gets another crop
  or size is drawn from the kept frame at once. The cost is one more surface per session.
  When the source goes still, an overlay whose pacing held back the last frames is given the
  kept frame, so a 15 FPS overlay ends on the same picture as its 60 FPS source.
- **No demand.** A stream cannot be paused without ending it. With no demand its frame interval
  is set to five seconds and nothing is drawn; a returning demand sets the rate back. Rate,
  resolution and cursor changes go through `updateConfiguration`, never a restart. Settings the
  stream refuses are sent again with the next look at the source.
- **Adaptive rate.** ScreenCaptureKit already stays silent while nothing changes, so there is
  no capture rate to lower. What a still source would cost is the live activity (no App Nap, no
  timer coalescing): a session gives it up after ten seconds of stillness, the last step of
  `IDLE_STEPS`, and takes it back with the next frame. The activity is held only while some
  session has demand and a source that changes.
- **Main thread.** AppKit work is handed to the main dispatch queue and waited for, at most
  five seconds; a job that has not started by then is cancelled and the call fails. Panels are
  held in handles that can travel between threads but only open on the main thread, and that
  are released there wherever the handle is dropped.
- **Pooling.** A released overlay is made transparent, emptied (one cleared frame, drawn on its
  own queue, never on the main thread), hidden and kept, up to eight.
  The next overlay gets it with every property set again. A panel is only destroyed when the
  pool is full or the panel could not be emptied.
- **Sources.** Monitors come from CoreGraphics (no permission needed, any thread), windows from
  ScreenCaptureKit. Listed are windows on layer 0 of other applications, at least 16 points on
  each side, that are on screen or have a title. A window off screen is reported as minimized.
  `stable_key` is the display's vendor, model and serial number; `app_key` is the bundle identifier.
- **Losing and resizing a source.** ScreenCaptureKit says nothing when a captured window is
  closed: the stream falls silent, as it does for a window that stands still (measured on the
  CI runner). So a session looks for its source itself, with CoreGraphics calls that read
  geometry only: four times a second while samples arrive, and once a second from a timer the
  system may coalesce, which runs only while some overlay wants the session's frames. A
  missing source ends the session with `SourceClosed`; a new size is reported and the stream
  is told to deliver it. A display that sleeps is still connected and ends nothing. A crop
  that a shrunken source no longer reaches shows the whole frame instead of nothing. A stop reported by ScreenCaptureKit ends the session too. A session
  nobody watches has no timer and looks the moment a demand returns.
- **Coordinates.** A position in points becomes desktop pixels by the scale of the display it
  is on. That is exact with displays of one scale; mixed scales are Phase 5. A window source
  keeps the scale it had when its session started, so dragging it to a display of another
  scale changes neither its size in pixels nor what a crop shows.
- **Capture exclusion.** Overlays and the app's own window are left out of every display
  capture the app makes, through the content filter. The filter needs the system to list this
  app, which it does a moment after the app's first window exists; a display capture asks for
  a fresh list, waits up to a second for the app to appear in it, and does not start without. `can_exclude_from_capture` is true only before
  macOS 15: from there on ScreenCaptureKit shows windows that ask to be left out.
- **Device loss** does not happen on Apple Silicon, where the GPU is part of the chip, so
  `DeviceLost` is never reported.
- **Tests and benchmarks** take two options the app never sets: generated frames in place of
  ScreenCaptureKit for monitor sources, and capture of the process's own windows.

## Capture engine (Phase 4C)

`ulo_core::engine` is the platform-independent half of every overlay. Its module documentation
is the contract; this is the summary.

```
Tauri commands            src-tauri/src/commands.rs      worker threads
   │
EngineHost                src-tauri/src/overlays.rs      one lock, event thread, IPC event
   │
Engine                    overlay list, lifecycle, validation, rollback
   ├── SessionManager     one capture session per source, counted, shared
   └── CaptureBackend     the platform (trait)
         ├── CaptureSession   one running capture (trait)
         └── OverlaySurface   one native overlay window (trait)
```

- **The engine never sees a frame.** It tells a backend which surface shows which session and
  how each overlay should look (`SurfaceSpec`). Frames go from session to surface inside the
  backend, on the GPU, on the backend's own threads.
- **One session per source.** The key is the target (a monitor or a window) plus the cursor
  choice. A screen region is a monitor with a crop, and the crop is applied when a frame is
  drawn, so any number of regions of one monitor cost one capture. The session stops when its
  last overlay closes or moves away.
- **No demand, no work.** The engine tells each session the fastest refresh rate any of its
  visible, unfrozen overlays needs (`SessionTuning::demand`). With none, the session must cost
  nothing without being ended: ending and restarting would leave a system handle behind on
  Windows each time.
- **Pacing is shared arithmetic.** `FramePacer` limits one overlay to its refresh rate and
  `AdaptiveRate` slows a capture whose source stands still (30, 15, then 5 FPS after 1, 3 and
  10 seconds; full speed again on the first change). Backends own the timers and call these.
- **Lifecycle.** Created, then running until closed. While running, three independent facts
  (hidden, frozen, source lost) give the state the interface shows: source lost wins over
  hidden, hidden over frozen. Freezing is not saved, because the frozen picture is not kept.
- **Changes are all or nothing.** A patch is validated first, then applied to the window, then
  the session is switched if the source or cursor choice changed. The old session keeps running
  until the new one is connected, so a failure puts the overlay back exactly as it was.
- **Losing a source.** A backend reports `SessionEnded` once. The overlays on that session keep
  their window and last frame and become "source lost" with the reason. After a lost graphics
  device the engine restarts the captures by itself; anything else is found again as described
  under [Saved layouts and source recovery](#saved-layouts-and-source-recovery-phase-8). `overlay_update` with a `target` reconnects, and keeps the crop when
  the target is the same source. A session that has ended but whose event is still queued is
  never joined: the engine asks `CaptureSession::ended` first. Systems reuse ids, so a
  reconnect to the saved id is refused with "not found" when the source now behind that id has
  a different stable key than the saved one.
- **Crops follow the source.** A crop is fitted into the source size the session reports, when
  an overlay is attached and when the source changes size, so a backend never gets a crop
  outside the picture.
- **Settings reach the engine in saved order.** A command holds `AppState::settings_order` from
  saving to `apply_settings`, and never holds the database lock while it waits for the engine.
- **Windows are pooled.** `release_surface` returns the native window to a `SurfacePool` and
  `create_surface` reuses it, because macOS leaves memory behind for every destroyed overlay window.
- **Refusals.** A source list leaves out what is known not to be capturable, and starting a
  capture can still fail with `SourceRefused`; nothing is left running when it does.
- **Threads.** The engine sits behind one lock in `EngineHost` and is only called from worker
  threads, never from the main thread: a backend may wait for the main thread (AppKit) or for
  its own overlay thread (Win32). Every command that reaches the engine is declared
  `#[tauri::command(async)]` for that reason, and tray or shortcut handlers must hand over to a
  worker thread too. Backend events arrive through an `EventSink`, are queued, and are handled
  on the `ulo-engine-events` thread, which sleeps until one arrives.
- **Telling the frontend.** After every successful change, every failed one that still left an
  overlay different, and every backend event that changed something, `EngineHost` emits `overlays:changed` with all overlays (`OverlayInfo[]`), while
  still holding the lock, so the frontend sees changes in the order they happened.
- **Coordinates.** Overlay frames and source bounds are desktop pixels: physical pixels, origin
  at the top-left of the primary monitor. Crops are source pixels. Backends convert.
- **Personal data.** Window titles, application names and paths travel only as
  `SensitiveText`, which prints as `<hidden>` in debug output. `BackendError` carries none.
- **Choosing the backend.** `src-tauri/src/platform/` has one file per system with the same
  one function, `create_backend`; whether capture works is the backend's own answer in
  `BackendCapabilities`, which `app_info` also reports. Commands reach the engine through
  the `OverlayService` trait and never name a backend, so tests run them on the fake one. Debug builds on other
  systems use `engine::fake::FakeBackend` with made-up sources, so the interface can be
  developed against real commands on a cloud machine.
- **Testing.** Everything above is tested against the fake backend (`crates/ulo-core/tests/engine.rs`).
  `src-tauri/src/ipc_tests.rs` calls the real commands by name with JSON through Tauri's mock
  runtime, which catches a renamed command or argument.

## Overlay window behaviour (Phase 5)

What an overlay does under the user's hand and how it looks is decided once, in `ulo-core`,
and carried out by each backend.

- **Desktop pixels.** `SurfaceSpec.frame` is in desktop pixels on both systems, and every
  position in desktop pixels belongs to exactly one monitor. Windows reports monitors that
  way. macOS reports points; `DesktopLayout::from_logical` lays the displays out in pixels,
  each next to the one it touches, so displays of different scales do not overlap.
- **Logical lengths.** Corner radius, border width, the controls, the resize band and the
  snapping distance are logical units, multiplied by the scale of the monitor the overlay is
  on. An overlay moved to a monitor of another scale keeps its logical size, and the pointer
  keeps holding the same spot of it. The monitor an overlay is on is the one under its centre;
  while it is dragged, the one under the pointer.
- **A drag is computed from its start.** `interact::Drag` remembers the frame and the pointer
  when the button went down; every pointer position gives the frame directly, so rounding
  never adds up. Snapping (`snap`) pulls an edge to the free area of a monitor or to another
  overlay's edge when it is within 12 logical units. An aspect-locked resize does not snap.
- **The backend moves the window, the engine hears once.** The built-in window drag of either
  system is not used (on Windows it freezes the overlay, on macOS it knows nothing of the
  rules above). While the button is down only the backend knows where the window is. When it
  comes up the backend sends one `SurfaceMoved`. The engine records the frame within the size
  limits and applies the overlay's description again, which is how a frame the engine had to
  correct reaches the window. A frame that arrives from the engine during a drag ends the
  drag; any other change leaves the window in the user's hand. A drag that ends because the
  overlay became click-through or hidden is reported like one the user let go of. When the
  system itself moves a window (a monitor went away), the backend notices with the next
  pointer event, tests the pointer against the real place and reports it.
- **Look in the draw call.** `look::draw_constants` turns fit, zoom, pan, crop, corner radius,
  border and background into twenty-four numbers. The fragment shader of each backend (HLSL
  and Metal, the same arithmetic) samples the source where the picture is, writes the
  background beside it, and cuts corners and draws the border with a signed distance. Output
  is premultiplied alpha, so round corners need a non-opaque surface: always on Windows
  (DirectComposition), on macOS only while the style has transparent parts. On Windows an
  overlay without corners and border is drawn by a second, plain shader into a viewport of
  the picture's size, over a cleared background: the CI machine renders in software, where
  every operation per pixel shows as CPU time.
- **A crop is exact.** Texture coordinates never come closer to the edge of the shown part
  than half a texel, so smoothing an enlarged picture cannot mix in what lies beside a crop.
- **Shadow.** Windows: a layered, click-through window right below the overlay shows a picture
  from `shadow::ShadowLayout::paint`. It is repainted when size, radius or scale change, never
  per frame. macOS: the window server's own shadow.
- **Floating controls.** `controls::paint` makes one small picture; Windows shows it in a
  second composition visual, macOS in a layer above the Metal layer. They exist only while
  the pointer is on the overlay and nothing is being dragged. A press that ends on the same
  control sends `ControlPressed`; the backend changes nothing itself.
- **Freeze keeps a frame.** A frozen overlay must be able to draw its picture again when its
  size or look changes. Windows takes one more frame when the overlay freezes, draws it and
  copies it, because the capture has only two buffers and a frame held back halves its rate.
  The copy is dropped when the overlay leaves its source. A source that stands still may
  need a new capture to send that frame (see "No demand, no work"). If none came after
  300 ms the overlay stops waiting and stays on the picture it shows, without a copy. A later change of its size
  or look is then not drawn until it runs again: a frame taken later could be newer than the
  freeze. macOS keeps a reference to the
  newest frame at the moment the overlay stops, for at most two frozen overlays per source,
  because each one holds a buffer of the capture. A frame that arrived after the overlay
  stopped is never shown in it.
- **Privacy.** `sensitive` marks an overlay. The engine's privacy mode sends such overlays a
  description with `visible: false` and reports `hidden_by_privacy_mode`; the user's own
  choice to show or hide is kept. A sensitive overlay also asks to be left out of captures.
  A window that refuses the switch is asked a second time at once and again with every later
  change; until it obeys it is not reported as hidden (`Engine::privacy_mode_settled`).
- **Out of reach.** `CaptureBackend::desktop_layout` gives the monitors with the part the
  taskbar, menu bar and Dock leave free, without reading the list of windows, so it works
  without the capture permission. `Engine::bring_on_screen` moves an overlay of which less
  than 48 pixels lie in a free area into the free area of the nearest monitor.

## Interactive mode (Phase 10)

Off until the user turns it on for one overlay. From then on what the pointer does on the picture
is done to the source: clicks of three buttons, double clicks, drags, scrolling and hovering.
The keyboard is not forwarded, no window is brought to the front, and the user's own pointer
stays where it is.

```text
 overlay window ─► Interaction + SourceMap ─► Forwarder ─► "ulo-input" thread ─► InputInjector
 (pointer event)   (whose is it, which pixel)  (queue)                            WindowInput (Windows)
                                                                                 EventInput (macOS)
 engine ◄─ BackendEvent::InputOutcome { refused } ◄──────────┘
```

- **Pro.** `Engine::update_overlay` asks the plan for `Feature::InteractiveMode` when the mode is
  turned on, before it looks at the permission. Turning it off is never refused, and an overlay
  that is interactive when a license is removed stays so until then. The capture preview is never
  interactive.
- **State, not configuration.** `interactive` is in `OverlayInfo` and `OverlayPatch`, not in
  `OverlayConfig`, so no layout can bring it back: the user has to say it again. It ends with
  another source, a lost source, click-through and emergency recovery. It is held back while the
  overlay is frozen or hidden, because the user cannot see what a click would hit.
- **Which pixel.** `ulo_core::forward::SourceMap` turns an overlay pixel into a source pixel
  with the same `view::layout` the picture is drawn with, through crop, fit, zoom and pan.
  Border, bars and round corners hit nothing. Property tests hold this against the drawing.
- **Whose press.** The resize band, the floating controls and everything while Alt (Option) is
  held stay with the overlay; the gaps between the controls move it. `Interaction` sees to it
  that every press a source is told of gets exactly one release, whatever happens to the overlay
  in between, and that a drag goes on beside the overlay.
- **Never in the way.** Injection runs on a thread of its own, which starts with the first input.
  Moves are at most one in 8 ms and replace each other in the queue; an app that hangs delays
  no overlay. When an overlay stops forwarding, what a slow source has not been given yet is
  taken back, except the releases of presses it did get. Presses only count as a double click
  when one window got both. Quitting waits up to two seconds for the releases. Nothing runs
  while no overlay is interactive.
- **Late input.** Whoever acts on an input can be behind, so what belongs to it is noted when it
  happens: the keys held with it and, on an overlay of a monitor, the window under it. If that
  window is gone by then, the click goes nowhere. A drag keeps the place and size of the source
  it began with, in `Interaction` and in the injector, so an app that moves or resizes its
  window along cannot run away from the pointer.
- **Moved overlays.** When something other than the user's hand moves an overlay, a press that
  goes through it ends: the button comes up where the source last saw the pointer. While the
  monitors change nothing is passed on, because the window can be anywhere.
- **Refusals.** An injector says why an input was not taken (`InputRefusal`). The engine keeps it
  with the overlay, the pointer turns into a "no" sign and the settings say what to do. A refusal
  names no window.
- **Windows** posts window messages to the deepest child window at the point, found the way the
  system finds it. `SendInput` is not used: it moves the user's own pointer. Refused:
  windows of elevated programs (the system blocks them), windows protected from capture,
  disabled and hung windows, minimized ones, title bars and frames, this app's own windows, and
  store apps, which ignore posted messages, and the system's programs that ask for passwords and
  permissions. A password dialog that an app opens in its own process cannot be told from its
  other windows.
- **macOS** posts events to the process that owns the window (`CGEventPostToPid`). They are made
  as `NSEvent`s: such an event names its window and the place in it, and AppKit drops a mouse
  event without a window, which is what `CGEventCreateMouseEvent` gives. A scroll event for a
  window can only be had by turning a mouse event into one. Tried on the CI Mac with a window of
  our own, Chrome and Safari. Posting needs the Accessibility permission, which the app asks for
  only after the user turned the mode on and read why. Refused: windows that hide their content
  from other apps, password and permission prompts, windows that are not on the screen, the menu
  bar and the Dock.
- **macOS, apps that are not in front.** Every view decides whether it takes a left click while
  its app is behind another (`acceptsFirstMouse`). Chrome does, Safari's pages do not; right
  clicks and scrolling always arrive. There is no public way to learn that a click was dropped,
  so the setting says it beforehand. Bringing the app to the front would cover the user's work.
- **Only public interfaces.** An app that takes input only from the real mouse, or only while it
  is in front, is told apart where that is possible and otherwise simply does not react.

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
  `WM_DPICHANGED` the window keeps the rectangle it was given (changed in Phase 4W: the engine
  gives frames in physical pixels, and a window that resized itself would no longer match its
  description). Conversion between logical and physical units belongs to `ulo-core` and the UI.
- **Resizing.** The swap chain is resized when the next frame is drawn. A capture delivers no
  frame while its source is unchanged, so until then the picture already on screen is
  stretched to the new window size with a composition transform.
- **Dragging is not built yet.** Letting the system drag the window (`HTCAPTION`) runs its
  modal move loop, which stops the overlay thread from rendering until the button is
  released. Phase 5 must move the window from mouse messages itself.
- **Self-capture.** Overlay windows set `WDA_EXCLUDEFROMCAPTURE`, so an overlay of a monitor
  does not show itself. The same call is the basis of privacy mode in Phase 5.
- **Capture border and cursor.** The yellow border is switched off where the system allows
  (Windows 11); Windows 10 always draws it. The app has to ask for that once
  (`GraphicsCaptureAccess`), or Windows ignores the switch. Cursor capture is an option per session.
- **Latency figure.** "Capture to present" is the time from the frame's system timestamp to
  `Present` returning. Time until the pixels are lit cannot be measured without real hardware.

## Windows engine backend (Phase 4W)

`ulo_platform_windows::WindowsBackend` implements the engine's three traits. The module
documentation of `backend.rs` and `runtime.rs` has the detail; this is the summary.

- **One overlay thread owns everything native.** Windows, swap chains, capture sessions and
  the Direct3D device live on the `ulo-overlays` thread. What the engine holds are handles
  that send a job to that thread and wait for the result. Frames never leave the thread.
- **One wait.** The thread sleeps on the job event, one frame event shared by all capture
  sessions, one timer, the swap chains that are holding a frame back, and the message queue.
  Nothing polls. The shared frame event keeps the number of handles independent of the
  number of captures; a wait takes 63 handles at most, and overlays past that are looked at
  every 2 ms while they hold a frame back.
- **Nothing before it is needed.** The device is created with the first overlay or capture.
  An app that shows no overlay has one sleeping thread and no graphics memory.
- **No demand, no work.** With no demand the thread stops taking frames. The frame pool is
  full after two and the system then copies nothing. When demand returns, or an overlay is
  shown, unfrozen, resized, recropped or newly connected while the source stands still, the
  frame pool is given new buffers. That makes Windows deliver the source as it is now
  without restarting the capture session, which would cost a system handle each time. A
  source that stands still does not always answer that when the pool was already empty (seen
  on CI). If nothing came after 60 ms, the capture alone is started anew, because a new one
  always begins with a frame; the engine's session stays the same. That happens at most every
  300 ms for one source, unless an overlay has nothing to show without it, and not for a
  minimized window. `BackendStats::captures_restarted` counts it.
- **Pacing keeps the last frame.** A frame that arrives before an overlay's next frame is due
  is held and drawn when it is due, unless a newer one replaces it. Dropping it would leave
  an overlay showing the frame before last after its source stops changing. Where the system
  offers it (newer Windows 11), the capture itself is told not to deliver more often than
  the fastest overlay needs. `AdaptiveRate` has nothing to slow down: Windows Graphics
  Capture is silent while a source stands still.
- **Opacity, click-through, stacking.** Opacity is a DirectComposition effect on the overlay's
  visual: no redraw and no layered-window copy. Click-through adds `WS_EX_TRANSPARENT` and
  `WS_EX_LAYERED`, which is what lets input reach other applications' windows; the picture
  still comes from DirectComposition. Always-on-top is the window's topmost flag.
- **Self-capture.** Windows can keep a window out of every capture or of none; there is no
  per-capture choice. So while a monitor is being captured, every overlay is kept out of all
  captures, whatever its own setting says, and when the last monitor capture stops each
  overlay returns to its own setting. A capture of a window never contains an overlay.
- **Pooled windows.** A released window is hidden, its buffers are shrunk to a few pixels, and
  it waits in a `SurfacePool` of 8. Before reuse it is moved, resized and cleared.
- **Sources.** Monitors come with a device interface path as `stable_key`. Windows are listed
  the way Alt+Tab would: visible, top-level, titled, not a tool or owned window, not cloaked,
  not the desktop shell, and never a window of this process. `app_key` is the executable's
  path. A window that exists but cannot be captured gives `SourceRefused`, a handle that is
  no window or monitor `SourceNotFound`.
- **An overlay of a monitor does not feed itself.** An overlay sits on the monitor it shows, so
  every frame it presents makes the system compose that monitor again, and the capture reports
  a new frame although overlays are not in it. On Windows 11 24H2 and later the capture says
  what changed in a frame. A frame of a monitor is not handed on (`frames_ignored`) when every
  changed part is exactly the rectangle of an overlay that presented within the last 250 ms.
  A smaller change inside an overlay's rectangle is the monitor's own content, such as the
  mouse pointer, and is shown. On the CI runner a 60 FPS overlay of a still desktop fetched 68
  frames in two seconds before this and 8 after.
- **Before Windows 11 24H2 the backend looks for itself.** There the capture does not say what
  changed. After a monitor overlay has presented, a frame of the monitor is compared with a
  copy of an earlier one by a compute shader (`compare.rs`), which reads back one number and
  never a pixel. The same picture again is ignored like above. `EchoWatch` in `ulo-core`
  decides when that is worth it: 50 ms after the overlay started to draw, then at doubling
  intervals up to half a second while the screen really moves, and with every frame once the
  overlay is at rest, so that the first change shows at once. The copy exists only while
  a monitor is captured on such a system. Tests switch the reported regions off with
  `ignore_changed_regions` to run this way on any Windows.
- **A window that was just opened** can be refused by the system for a moment. `capture_item`
  asks up to four times, one composed frame apart, before it says that the source is lost.
- **After a device loss on a GPU**, a replacement on the software renderer is a stand-in: the
  overlay thread looks for the GPU again after 5 seconds, then at doubling intervals up to 5
  minutes, and moves everything back when it is there.
- **Device loss.** The device's removed event is one of the handles the thread waits on, and any
  draw, present or frame fetch can report a removed device too. Either way the device and every
  overlay's swap chain are rebuilt on the same window, and every session ends with
  `DeviceLost`; the engine starts them again. An overlay whose swap chain could not be rebuilt
  at once gets it when a device exists again or when it is connected to a capture.
  `simulate_device_loss` runs the same path in tests.
- **Diagnostics.** `stats`, `probe` (the window as the system has it), `read_back` (the last
  presented picture) and `record_presentations` exist for tests and benchmarks only.

## Shortcuts, tray and startup (Phase 7)

```text
 key press (plugin, main thread) ─┐
 tray menu item (main thread) ────┼─► ActionQueue ─► "ulo-actions" thread ─► OverlayService
 overlays_emergency_recover ──────┘        (never blocks)                    ShortcutService, Shell
```

- **Where things are.** `ulo_core::shortcuts` holds everything that needs no system: the
  spelling of a combination (`Accelerator`), the actions and their defaults, and `ShortcutMap`,
  the one place that decides conflicts. `src-tauri/src/shortcuts.rs` applies its decisions to
  the database and the system; `actions.rs` runs the actions; `startup.rs` holds the startup
  rules; `desktop.rs` is the real desktop behind them (plugins, tray, window). Tests replace
  `desktop.rs` with stand-ins through three traits: `HotkeyRegistrar`, `AutoLaunch`, `Shell`.
- **Spelling.** Modifiers in the order `Ctrl`, `Alt`, `Shift`, `Meta`, then one key, joined by
  `+`: `Ctrl+Alt+Shift+H`. `Meta` is the Windows key or Command; `Ctrl` is Control on both
  systems. Keys are named by their physical position on a US keyboard. macOS registers a
  hotkey by physical key; Windows registers by virtual key, which the keyboard layout assigns,
  so on Windows `desktop::key_code` looks the physical key up in the current layout when it
  registers (a later layout switch does not move a registered hotkey). A key other than F1 to F24 needs Ctrl, Alt or
  Meta. `src/lib/shortcut.ts` writes the same spelling; the native side accepts other
  spellings and answers in this one.
- **Defaults.** Ctrl+Alt+Shift with Backspace (emergency recovery), H (hide or show all), N
  (new capture), T (click-through under the pointer), F (freeze under the pointer). Pinned by
  tests on both sides. Only the user's changes are stored; an overlay's own shortcut
  (`overlay:<id>:toggle`) has no default and is dropped when the overlay closes and at every
  start, because overlay ids are not kept across restarts.
- **The emergency shortcut** can be changed, never removed, and no other action can take its
  combination. When the system refuses it (another program has it) it is listed as
  `unavailable`, and the tray item does the same job.
- **Emergency recovery** is `OverlayService::emergency`: under one engine lock, every overlay
  gets click-through off and hidden; an overlay that cannot be changed is closed. It runs on
  the actions thread and needs neither the webview nor the database.
- **Threads.** Shortcut and tray handlers run on the main thread and only put a `Job` into the
  `ActionQueue`. Registering a combination waits for the main thread, so the shortcut commands
  are `#[tauri::command(async)]`, and the main thread never takes `ShortcutService`'s lock:
  the key handler finds the combination in `desktop::HotkeyTable`, and the actions thread asks
  the service which action it means.
- **A change of a shortcut** happens in this order, so a failure leaves everything as it was:
  register the new combination, store (one transaction, `Shortcuts::apply`), release the old
  one. The combination the user asks for must be accepted by the system, also when it is
  taken over from an action where it did not work.
- **The pointer** for "under the pointer" comes from `platform::pointer` as an
  `actions::Pointer`, which answers whether it is over a frame. On Windows that is a
  comparison in desktop pixels. On macOS it is one in points, on the display the frame is on:
  with displays of different scaling their pixel rectangles can overlap, so a pixel position
  alone can be two places.
- **Hide or show all** remembers every overlay it or emergency recovery hid, across several
  presses, until they are shown again. An overlay shown by hand leaves that memory.
- **Closing and quitting.** The main window is created hidden and shown in `setup`, unless the
  system started the app (`--autostart`), "start minimized" is on and the tray icon exists.
  Closing it hides it when
  "close to tray" is on and the tray icon exists; otherwise it quits. Quitting always goes
  through `Job::Quit`: the actions thread closes every overlay (`OverlayService::shutdown`),
  then exits. A watchdog ends the process after eight seconds if that hangs.
- **Launch at startup.** `settings_update` and `settings_reset` change the system's entry
  before they save, so a change the system refuses fails with nothing saved. At a start with
  real settings (not the stand-ins of an unreadable or just replaced database): setting and entry both on, the
  entry is written again for the current path; setting on but entry off, the setting goes off,
  because the user switched the app off in the system; setting off, the entry is removed.
  The entry is always the current user's (`auto-launch`, never the machine-wide key).
- **Recording a shortcut.** A combination the app has registered never reaches the webview.
  While the editor is open it calls `shortcuts_set_recording`, and the actions thread sends
  such a press to it as `shortcuts:recorded` instead of running the action. That includes the
  emergency keys, so recording only lasts while the main window has focus (the window event
  and the editor both end it), and ends by itself after a minute unless the editor renews it.
  The tray is not affected.

## Saved layouts and source recovery (Phase 8)

- **What a layout is.** Per overlay a `SavedOverlay`: its `OverlayConfig`, with the source
  described by title, application and key, and its own shortcut. The system's ids are left out,
  because they mean nothing later. Titles reach the disk only when the user saves a layout;
  the open overlays are not mirrored to the database on their own.
- **The rule for matching** (`engine/matching.rs`): a wrong match shows the wrong window, a
  missed one costs a click. So a source is taken without asking only when there is no doubt.
  - A window needs the same application key and the same title, apart from marks that
    applications add and drop on their own (a count of up to three digits in front, a sign
    for unsaved changes). Two different counts are not the same title, for they can be names. A
    similar title is never enough. A sensitive overlay needs the title letter for letter. What counts is the title the window had last: a backend looks at it
    about once a second (`CaptureSession::source_title`), and the engine takes it over when the
    window is lost.
  - A monitor needs the same hardware key.
  - A second source that fits as well is a reason not to match, also when it is out of sight
    on another virtual desktop (`SourceList::out_of_sight`), and also when it was there while
    the source was saved or lost (`OverlaySource::ambiguous`). The windows that were open when
    a window closed are remembered, so none of them is taken for it later. On macOS two displays
    with the same vendor, model and serial number get no key at all, also after one of them was
    unplugged.
  - An overlay of a part of a source needs the source in about the size it had
    (`OverlaySource::size`). In another size the same rectangle shows something else, perhaps
    what it was chosen to leave out. So a screen region waits for its resolution, unless the
    user reconnects it. A few pixels less may cut off some of a part at the edge: up to half of
    it, or little more than was cut off when it was last seen. The crop stays as the user chose it.
- **Everything else is the user's.** The overlay opens as `sourceLost` with the reason
  `notRestored`, and its window stays off the screen: there is no picture to show.
  `overlay_recovery_candidates` ranks the sources, and `overlay_reconnect` with a target takes
  the user's word. Other lost overlays of exactly the same source follow that choice.
- **Looking for lost sources.** The engine never looks by itself. `Engine::recovery_wanted`
  says whether looking can lead anywhere, and `RecoverySchedule` when: soon after something
  happened, then every 2, 10 and 30 seconds. The thread that takes the backend's events waits
  with that as its timeout, so an app without a lost overlay has no timer. A frozen overlay is
  left alone, for its last picture would be lost, and so is a capture that the user or the
  system ended on purpose. After three captures that failed or did not last, the engine stops
  trying, because Windows keeps a small handle for every capture ever started. Whether an
  overlay is still looked for is `OverlayInfo::looks_for_source`, so no screen has to guess.
- **When the monitors change or the computer wakes** a backend waits half a second for the
  system to settle, puts its windows back where the engine has them, and reports
  `DesktopChanged`. Until then the place of a window is the system's doing, so it is not
  reported as the user's. The engine then moves what can no longer be reached onto a monitor
  and remembers where it was (`Recovery::home`). It goes back when the monitor does, unless the
  user has moved it, and a layout saved in between keeps the remembered place. An overlay the
  user had put over the taskbar or mostly off an edge stays there as long as some of it can be
  seen (`Home::tucked`, saved as `OverlayConfig::tucked`); only "bring everything on screen"
  moves it. When a window refuses to be moved, the engine tries again with the next look.
  Windows sends `WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE` (the taskbar moved) and
  `WM_POWERBROADCAST` to every overlay window, so nothing while there is none; macOS has
  notifications for both (`watch.rs`).
- **Free and Pro.** The commands that save, change or open a layout ask
  `Licensing::require(Feature::SavedLayouts)`, the start asks `Feature::LayoutRestore`. The
  engine checks each saved overlay as if it were new. A lost overlay always gets its own source
  back, whatever the license says; another monitor in its place is checked like a new choice.
  The capture preview is never part of a layout and never closed by one.
- **Restoring** opens the saved overlays first and closes the old ones after, so a layout that
  cannot be opened at all leaves everything as it was. A shortcut that is taken by now is left
  out and counted. With "restore the last layout" on, the layout with the latest `last_used_at`
  is opened in the background at startup.
- **A layout that brings the app down is not opened again.** `Fact::OpeningLastLayout` is
  stored before the layout is opened at startup and taken back ten seconds after it is open, or
  when the app ends in an orderly way before that (`RunEvent::Exit`, or an update that closes
  it). It stays while the engine is still busy opening the layout, which may hang, and when
  opening it panicked. A start that still finds it, for the layout that is the last one now,
  leaves that closed, once, and the interface says so until the user has read it
  (`layouts_left_closed`, `LeftClosedNotice`).
- **Locks.** The database is never locked while the engine or the shortcuts are asked:
  `LayoutService` reads, lets go, works, and writes.

## Onboarding, permissions, updates and accessibility (Phase 11)

- **The introduction** (`features/onboarding/`) is shown instead of the app until the user has
  finished or skipped it. The database remembers that (`Fact::IntroductionDone`); a hint in the
  webview only avoids an empty first moment. Its steps are the welcome, on macOS the
  permission, the way out of a click-through overlay, and two choices. A tray entry or shortcut
  that opens a screen ends it. After a restart in the middle, which the permission needs, it goes
  on at the same step. The settings can show it again.
- **Permissions** are asked for when the user presses a button that says so, never by themselves.
  `ScreenRecordingGuide` is the one place that explains the macOS permission, with the request,
  the way through System Settings, the restart and a new look whenever the window gets the focus
  back. The capture screen, the settings, the home screen and the introduction use or link to it.
  The introduction asks only for what every overlay needs; the Accessibility permission is
  explained and asked for when interactive mode is turned on for the first time.
- **`permission_settings_open`** takes a permission, not an address, so the webview cannot make
  the app open anything else.
- **Updates** are the only thing that goes online (`updates.rs`, `updater.rs`).
  - `UpdateService` holds the state and the rules, `UpdateSource` the network and installer, so the
    rules are tested with a stand-in and the real plugin against a local server.
  - With "Check for updates" off, a check is refused and one under way is broken off. The app looks
    30 seconds after its start when the last look is a day old, and never before the introduction,
    whose first page says so and whose last has the switch. It downloads and installs only when the user says so.
  - `requireSignedVersion` is on: a package has to be signed for the version the server
    announced, so an old version cannot be offered as a new one.
  - The key and the server address in `tauri.conf.json` (`plugins.updater`) are empty until the
    owner has made the key. A build without them says that it never goes online.
  - Failures the user did not ask for are not shown. After the restart the app says whether the
    update worked, by comparing its version with `Fact::UpdatingFrom`.
- **Restarting** (`app_restart`, and installing an update) is `Job::Restart`: overlays are closed
  the way "Quit" closes them, then the app starts again with its window in front.
- **Accessibility.** `test/accessibility.test.tsx` runs axe over every screen, state and dialog,
  and `test/contrast.test.ts` computes the contrast of the tokens in `styles.css`. Edges that show
  what a control is use `border-control` (3 to 1); `border-border` is decoration. `styles.css`
  also answers "reduce motion", "more contrast" and the contrast themes of Windows. The first tab
  stop skips the navigation.
- **Empty and failed are different.** A list that could not be read says so and offers to try
  again; it never looks like an empty one (`unreadable` in the layout and shortcut stores).
  `WindowErrorBoundary` is the last resort when the shell itself fails.

## Control by AI agents (Phase 14)

```
AI agent ──MCP on stdin/stdout──► helper: the app's own program, started with `mcp`
                                      │  named pipe (Windows) or Unix socket (macOS)
                                      ▼
                         ulo_agent::Server in the running app
                                      │  ToolCall
                                      ▼
                         AgentService (src-tauri/src/agents.rs)
                            judge() in ulo_core::agent: allow, ask, block
                                      │
                         the same services the window uses
```

**Who holds which part**
- `ulo_core::agent` holds the rules as one pure function, `judge`. It takes requests apart field by
  field, without `..`, so a new field of an overlay does not compile until somebody has decided
  what agents may do with it.
- `ulo-agent` holds the channel, the keys and the tools. It knows no rules.
- `AgentService` carries out what was decided. Agents have tools and no commands: settings,
  shortcuts, the license, updates and the answer to a question cannot be reached from there.

**Getting in.** There is no network port. The pipe or socket admits only the same user of the
computer. Its address is random at each start and is written to `agent/address` in the app's data
folder. Both sides then prove that they know the agent's key (HMAC-SHA256 over fresh random
numbers), the app first, so a program that puts itself in the app's place learns nothing. The
database holds a value derived from the key, not the key. The Pro license is checked whenever the
service starts and whenever the license changes.

**Changes happen one at a time.** A change has the *turn*, and keeps it while the user is asked. So
nothing moves over the question, and no second agent can ask at the same time. Overlays that lost
their source are not reconnected meanwhile, unless the user does it. After a yes the
request is judged again as things are then: if it would now do more than the user agreed to, it
does not happen.

**Covering the screen.** `judge` knows the monitors and counts overlays where they end up: a place out
of sight counts where the overlay comes back to, and a new overlay without a place gets one before
the request is judged. Overlays the user put somewhere count only once an agent has moved or shown
them. When the monitors are not known, the user is asked. An overlay that large is also asked about
when it becomes less transparent, comes in front or takes clicks again.

**What is sensitive** is the source, not only the overlay: showing the same window or monitor in
another overlay asks, too. While a sensitive overlay waits for its source, every window of the same
app could be it. A sensitive overlay also asks before it gets clearer: larger, less transparent, in
front, further on the screen or on another monitor, and before it is closed, because the note goes
with it. An overlay that is interactive or lets clicks through asks before it changes place or look:
a click of the user could otherwise hit what they do not see. That a monitor has such a window on it cannot be recognized.

**The next start.** Layouts an agent saves, replaces or opens do not count as last used, so the app
goes on opening the user's own at its start.

**The question** is a dialog in the app's window, over whatever the window shows. The window comes
to the front of everything without taking the keyboard, and goes back after the answer. On Windows
that is done natively (`ulo_platform_windows::attention`), because Tauri activates a window with
every change to it. On macOS the question does not show over another app's full-screen Space: the
system keeps windows of ordinary apps out of there, and being an app without a Dock icon only for
the question would be worse. Without an answer nothing happens, and the agent is told. The focus
starts on "Don't allow", "Allow" cannot be pressed for the first moment, and after 50 seconds
without an answer it is a no. It shows the agent's name as the user wrote it, the name of the
overlay or layout, the app it shows and what a yes means. Names with characters that cannot be seen
or that turn the text around are refused, because they could make it read differently.

**Limits.** 60 calls at once and 5 a second after that; 16 overlays and 50 layouts, whoever made
them; names of 80 characters; 20 agents; 8 connections; 32 calls of one agent that wait. After three refusals in a row an agent cannot ask for two minutes.

**What agents see.** Never a picture. Titles of windows and the names of the user's overlays can
hold private things, so they are left out until the user has allowed it for this connection. What
comes from the computer is marked as data in the instructions the agent gets, because a window title
could try to give it orders.

**Emergency recovery** stops the agents first and then hides the overlays, and a change that was
under way is followed by another recovery. Until the user presses "Let them go on" every call is
refused. The state is kept only while the app runs.

**What this cannot stop.** The rules bind an agent that uses this channel. A program the user has
given control of their mouse and keyboard, or that can write any file of the user, is as powerful
as the user: it could press "Allow" itself or change the app's database. No app can prevent that
from inside. The user guide says so.

**The helper** opens no window, does not touch the database and ends with the agent. It is the
installed program itself, so there is nothing more to install or sign. When the app is updated the
installer ends running helpers, waits until Windows has let go of the program's file
(`installer-hooks.nsh`), and the agent starts them again.
