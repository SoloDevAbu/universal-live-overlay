# Progress

One short entry per phase, newest first. Details are in the pull requests.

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
