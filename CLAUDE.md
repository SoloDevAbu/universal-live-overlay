# Working in this repository

Universal Live Overlay: Tauri 2 desktop app (Windows x64, macOS ARM64). Proprietary, sold commercially.

Read first, and only what the task needs:
- `docs/PLAN.md`: phases, dependencies, who owns which folder. Stay inside your phase's folders.
- `docs/ARCHITECTURE.md`: layering rules and the IPC contract.
- `docs/DEPENDENCIES.md`: license policy. Check it before adding any dependency.
- `docs/CI.md`: how CI stays cheap. Do not add jobs that repeat a build.

Rules:
- One branch and pull request per phase. Never push to `main`.
- Every pull request gets a code review, and its findings are fixed, before it is merged. CI must be green.
- Never weaken or delete a test or benchmark to make a build pass.
- Live frames stay in the native GPU pipeline. Never send them through IPC or JavaScript.
- Never commit secrets: signing certificates, the updater key, the license private key.
- Do not add an open-source license file.
- No window titles, screen content or personal data in logs.
- Do not use the owner's own machines for testing until Phase 13.
- Update `docs/PROGRESS.md` at the end of a phase, and `docs/DEPENDENCIES.md` when dependencies change.

Commands:
- Frontend: `pnpm lint`, `pnpm typecheck`, `pnpm test`, `pnpm build`, `pnpm format` (auto-fix).
- Rust: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- `cargo test -p ulo-core` regenerates `src/ipc/bindings/`. Commit the result.
- Licenses: `pnpm check:licenses`, `cargo deny check licenses bans sources`.
- Platform code cannot be built on Linux. Cross-check it with
  `cargo check -p ulo-platform-windows --target x86_64-pc-windows-msvc` and
  `cargo check -p ulo-platform-macos --target aarch64-apple-darwin`. CI does the real build.
- When `Cargo.lock` or `pnpm-lock.yaml` conflicts, take `main`'s version and regenerate it.
