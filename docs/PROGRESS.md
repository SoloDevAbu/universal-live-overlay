# Progress

One short entry per phase, newest first. Details are in the pull requests.

## Phase 0: Foundation (done)

- Cargo workspace with `ulo-core`, `ulo-storage`, `ulo-platform-windows`, `ulo-platform-macos` and the Tauri app in `src-tauri`.
- React + TypeScript + Tailwind frontend that shows app details fetched over typed IPC.
- SQLite storage with the migration harness and a settings table.
- Tests on both sides, lint, format, license policy checks.
- CI on Windows x64 and macOS ARM64, pull requests only.
- The full plan: [PLAN.md](PLAN.md).

**Next:** Phases 1 (tracks 1W and 1M), 2 and 3 can all start now and run at the same time.
