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
the overlay window types (Phase 1), the platform trait shapes (Phase 4).
