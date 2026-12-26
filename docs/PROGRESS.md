# Progress

One short entry per phase, newest first. Details are in the pull requests.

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
