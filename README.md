# Universal Live Overlay

Turn any part of your screen into a live, floating mini-window. A lightweight, offline-first
desktop app for Windows and macOS that mirrors a window or screen region into a customizable,
always-on-top overlay.

**Status:** in development. See [docs/PROGRESS.md](docs/PROGRESS.md).

## Development

Requirements: Rust (the version in `rust-toolchain.toml` installs itself), Node 22+, pnpm 10,
and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system.

```sh
pnpm install
pnpm tauri dev        # run the app
pnpm test             # frontend tests
cargo test --workspace  # Rust tests, also regenerates src/ipc/bindings
```

Before opening a pull request:

```sh
pnpm lint && pnpm typecheck && pnpm test
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

## Documentation

- [User guide](docs/USER_GUIDE.md)
- [Releasing](docs/RELEASE.md): signing, keys, updates
- [Tests on real computers](docs/DEVICE_TESTS.md)
- [Development plan](docs/PLAN.md): every phase up to release-ready
- [Architecture](docs/ARCHITECTURE.md)
- [CI](docs/CI.md)
- [Dependencies and licenses](docs/DEPENDENCIES.md)
- [Progress](docs/PROGRESS.md)

## License

Copyright © 2026 SoloDevAbu. All rights reserved. The source is visible for transparency; it is
not open source, and no permission is granted to use, copy, modify or distribute it.
