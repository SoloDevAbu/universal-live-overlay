# Development plan

Every phase from the empty repository to a release-ready app, in order. "Release-ready" means
the app is complete, tested and packaged as unsigned installers. Code signing, notarization and
publishing happen after that, once the signing accounts exist (see [After release-ready](#after-release-ready)).

The product specification is the source of truth for features. This document says in which
order they are built, how, how each phase is tested, and what can run at the same time.

## Decisions already made

| Topic | Decision |
|---|---|
| Test machines | Cloud machines and GitHub Actions only. The owner's Windows PC is used once, for the real-device pass in Phase 13. |
| Repository | Public, so GitHub's standard runners are free. No open-source license is added: the code stays proprietary. |
| Signing | Done by the owner when publishing, as is making the license keys. The repository builds unsigned installers and explains the steps in [RELEASE.md](RELEASE.md). |
| Pro | Sold on the owner's website. One purchase covers 2 devices. Unlocked by a license key that is verified offline. The key's signing private key never enters this repository. |
| Updates | The app may go online only to check for updates, and Settings has a switch to turn that off. |
| Oldest systems | Windows 10 22H2 (x64) and macOS 14 (Apple Silicon). |
| macOS status | Labelled beta until it has been tested on a real Mac, because hosted runners cannot prove smooth capture. |

## Workflow rules for every phase

1. One branch and one pull request per phase (or per track of a phase). Nothing is pushed to `main`.
2. **Every pull request gets a code review before it is merged, and every finding is fixed first.**
   Then CI must be green. Only then is it merged (squash).
3. Claude merges its own pull requests. The owner is asked only when a merge truly needs them.
4. Work never waits for a merge: the next independent piece starts immediately.
5. Pull request descriptions cover: what changed, how it was tested, performance impact, known limitations.
6. Tests and benchmarks are never weakened or removed to make a build pass.
7. New dependencies must pass the license policy in [DEPENDENCIES.md](DEPENDENCIES.md) and be added to its inventory.
8. Each phase ends by updating [PROGRESS.md](PROGRESS.md).
9. Performance rules that hold in every phase:
   - Live frames stay on the GPU inside the native pipeline. They never pass through JavaScript or Tauri IPC.
   - No capture session, GPU resource or timer exists while nothing needs it. Idle means near-zero CPU.
   - Overlays showing the same source share one capture session.

## Code areas

Phases that run at the same time own different folders, so their pull requests do not collide.

| Area | Folder | Purpose |
|---|---|---|
| Core | `crates/ulo-core` | Platform-independent types and logic: geometry, overlay model, session bookkeeping, snapping, IPC types. No OS, Tauri or database code. |
| Storage | `crates/ulo-storage` | SQLite, migrations, settings, layouts, shortcuts. |
| Windows | `crates/ulo-platform-windows` | Windows Graphics Capture, Direct3D 11 / DXGI, Win32 overlay windows. |
| macOS | `crates/ulo-platform-macos` | ScreenCaptureKit, Metal, AppKit overlay windows. |
| Bench | `crates/ulo-bench` (created in Phase 1) | Benchmark and stress harness. |
| Agents | `crates/ulo-agent` (created in Phase 14) | The channel between AI agents and the app: helper, keys, MCP tools. |
| License | `crates/ulo-license` (created in Phase 9) | Offline license key verification. |
| App shell | `src-tauri` | Tauri commands, tray, shortcuts, wiring. Thin adapters only. |
| Frontend | `src` | React UI. `src/ipc` is the only place that talks to Rust. |

Two shared files can still conflict between parallel phases: `Cargo.lock` and `pnpm-lock.yaml`.
The fix is always to take `main`'s version and regenerate (`cargo check`, `pnpm install`).

## Phase overview

| # | Phase | Depends on | Can run at the same time as |
|---|---|---|---|
| 0 | Foundation | none | none |
| 1 | Native capture and rendering feasibility, performance baseline (tracks 1W Windows, 1M macOS) | 0 | 2, 3 |
| 2 | App shell and design system | 0 | 1, 3 |
| 3 | Persistence and settings | 0 | 1, 2 |
| 4 | Capture engine (contract 4C first, then tracks 4W and 4M) | 1 | 2, 3 if still open |
| 5 | Overlay window behaviour (tracks 5W, 5M) | 4 | 6, 7 |
| 6 | Product screens wired to the engine | 2, 3, 4 | 5, 7 |
| 7 | Shortcuts, tray, emergency recovery, startup | 3, 4 | 5, 6 |
| 8 | Saved layouts and source recovery | 5, 6 | 9, 10 |
| 9 | Licensing and Free / Pro | 3, 6 | 8, 10 |
| 10 | Interactive mode | 5, 6 | 8, 9 |
| 11 | Onboarding, permissions, updates, accessibility, polish | 7, 8, 9 | 10 |
| 12 | Hardening and audits | 1 to 11 | none |
| 13 | Packaging and release readiness | 12 | none |
| 14 | Control by AI agents (added by the owner before the first release) | 13 | none |

```
0 ─┬─ 1W ─┐
   ├─ 1M ─┴─ 4C ─┬─ 4W ─┐
   ├─ 2 ─────────┤      ├─┬─ 5 (W, M) ─┬─ 8 ──┐
   └─ 3 ─────────┴─ 4M ─┘ ├─ 6 ────────┼─ 9 ──┼─ 11 ─ 12 ─ 13
                          └─ 7 ────────┴─ 10 ─┘
```

The longest chain is 0, 1, 4, 5, 8, 11, 12, 13. Phases 2, 3, 6, 7, 9 and 10 fit beside it.

---

## Phase 0: Foundation

**Includes.** Cargo workspace and crate skeletons, Tauri 2 app that starts, React + TypeScript +
Tailwind frontend, typed IPC with generated TypeScript bindings, SQLite with the migration
harness, test runners on both sides, lint and format, license policy checks, CI, and these documents.

**How.** Tauri 2, React 19, Vite, Tailwind 4, Biome, Vitest, ts-rs, rusqlite + rusqlite_migration, cargo-deny.

**Tests.** Rust unit tests for geometry, refresh rates, IPC types, storage and migrations.
Frontend tests with mocked IPC. CI compiles and tests on Windows x64 and macOS ARM64.

**Done when.** CI is green on both systems and the pull request is merged.

## Phase 1: Native feasibility and performance baseline

The riskiest part of the product is proven before features are built on it.

**Includes.**
- **1W (Windows).** Capture a monitor and a window with Windows Graphics Capture, and draw the
  frames in a borderless native window through a Direct3D 11 flip-model swap chain. The frame
  stays a GPU texture from capture to present. Decide per-monitor DPI handling.
- **1M (macOS).** The same with ScreenCaptureKit delivering IOSurface-backed frames into a
  `CAMetalLayer` in an `NSPanel`, with no CPU copy.
- **Benchmark harness** (`crates/ulo-bench`): measures frame rate, capture-to-present latency,
  CPU, RAM and GPU memory for a scripted scenario and writes JSON. A synthetic capture source
  (generated frames) makes the renderer measurable on machines where real capture is not possible.
- **Baseline file** committed to the repository, plus a CI job that fails when a metric
  regresses beyond a tolerance. This job stays active in every later phase.
- Decision record: `screencapturekit` crate versus `objc2-screen-capture-kit`; overlay window type on each system.

**How.** `windows` crate; `objc2` family. Each track adds a small example binary in its platform
crate. Spike code is written to engine quality so Phase 4 keeps it instead of rewriting it.

**Tests.** Pixel-correctness test: render a known pattern, read it back, compare. Resource
cleanup test: start and stop 100 sessions and check that handle and memory counts return to the start.

**Known risk.** Hosted runners have no real GPU (Windows uses the WARP software renderer,
macOS a paravirtual device on a virtual display). Where real capture cannot run in CI, the
synthetic source is used and the gap is listed for the real-device pass in Phase 13. Numbers
from hosted runners are for catching regressions, not for marketing claims.

**Found in Phase 1M.** The macOS runner does have Screen Recording permission, so real display
capture is tested in CI. What it cannot show is listed in [PROGRESS.md](PROGRESS.md) and goes
to Phase 13: real-hardware timing, on-screen presentation times, the permission-denied path,
window capture of real applications, multiple displays, Retina and HDR.

**Done when.** Both tracks show live or synthetic frames on screen in CI, and the baseline is recorded.

## Phase 2: App shell and design system

**Includes.** Navigation and routing for the six screens (Home, Capture selector, Overlay
manager, Saved layouts, Keyboard shortcuts, Settings) with meaningful empty states. Design
tokens, light / dark / system appearance, reusable components (button, switch, slider, select,
dialog, tooltip, toast, list), keyboard-first navigation, focus management, error boundary.
State management pattern and the IPC event pattern for Rust-to-frontend updates.

**How.** React Router, Zustand, Radix UI primitives (unstyled, accessible) styled with
Tailwind, Lucide icons. Screens use mocked IPC until Phase 6 wires them up.

**Tests.** Component and navigation tests with Testing Library, accessibility assertions
(roles, labels, keyboard operation) on every reusable component.

**Owns.** `src/` except `src/ipc/bindings`.

## Phase 3: Persistence and settings

**Includes.** Schema and migrations for settings, overlays, layouts, layout items, shortcuts and
license state. Typed repository API. Settings service with defaults and validation. Database
backup before a migration runs, and recovery when the file is corrupt (rename it, start fresh,
tell the user). Tauri commands for settings.

**How.** rusqlite (bundled SQLite) and rusqlite_migration. Shipped migrations are never edited.

**Tests.** Every migration is tested from every earlier schema version with data in place.
Round-trip tests for each repository. Corrupt-file recovery test.

**Owns.** `crates/ulo-storage`, and the settings commands in `src-tauri`.

## Phase 4: Capture engine

**Includes.**
- **4C (contract, first).** In `ulo-core`: the platform traits (`CaptureBackend`,
  `CaptureSession`, `OverlaySurface`), source descriptors (monitor, window, region), the
  session manager that shares one capture session between overlays using the same source
  (reference counted, released when the last overlay closes), the overlay lifecycle state
  machine (created, live, frozen, hidden, source lost, closed), and frame pacing for 15 / 30 /
  60 FPS with adaptive slowdown when the source is not changing. A fake backend makes all of
  this testable without an operating system.
- **4W and 4M (parallel).** Implement the traits on each system from the Phase 1 code: source
  enumeration, monitor / window / region capture, crop on the GPU, multiple overlays, freeze
  frame, no rendering work for hidden or frozen overlays, self-capture exclusion so overlays
  never capture themselves, capture border and cursor options where the system allows.
- Tauri commands and events for creating, listing, updating and closing overlays.

**Tests.** Lifecycle and sharing logic against the fake backend, including error paths.
Platform integration tests in CI: create several overlays on one source and check exactly one
session exists; close them and check everything is released. Benchmarks extended to 1, 4 and 8 overlays.

**Done when.** Overlays can be created from any source type through the IPC API on both systems.

## Phase 5: Overlay window behaviour

**Includes.** Always-on-top, per-overlay opacity, click-through, drag and resize with optional
aspect-ratio lock, snapping to screen edges, corners and other overlays (logic in `ulo-core`),
borders, corner radius, shadow, background, borderless presentation, live magnification (zoom
and pan on the GPU), multi-monitor placement, mixed-DPI correctness, privacy mode (hide the
overlay and exclude it from other capture apps with `SetWindowDisplayAffinity` and
`NSWindow.sharingType` where supported), minimal floating controls that appear on hover.

**How.** Tracks 5W and 5M in the platform crates. Snapping and geometry are shared and pure.

**Tests.** Property tests for snapping and aspect math. Platform tests that set each window
attribute and read it back. Mixed-DPI math tests with simulated monitor layouts.

## Phase 6: Product screens wired to the engine

**Includes.** Capture selector with source list, live preview and precise cropping (the preview
is a native surface, not frames sent to the webview). Home with quick capture, recent layouts
and active overlays. Overlay manager: customize, duplicate, freeze, remove. Settings for
appearance, performance, privacy. All error and recovery states.

**Tests.** Integration tests with mocked IPC for each flow. End-to-end smoke test of the real
app on the Windows runner with the Tauri WebDriver. macOS has no WebDriver support, so its
flows are covered by the IPC-level tests.

**Owns.** `src/features/*` screens and their commands.

## Phase 7: Shortcuts, tray, emergency recovery, startup

**Includes.** Global shortcuts with a conflict-checking editor, per-overlay and all-overlay
hide / show, the dedicated emergency shortcut that disables click-through and hides every
overlay, tray menu with the same emergency action, single-instance guard, launch at startup,
close-to-tray.

**How.** Tauri plugins: global-shortcut, autostart, single-instance. Tauri's built-in tray.
The emergency path is native and does not depend on the webview being alive.

**Tests.** Shortcut parsing and conflict tests. Emergency path tested at the engine level:
after it runs, no overlay is click-through or visible.

## Phase 8: Saved layouts and source recovery

**Includes.** Save, rename, organize, edit and restore layouts (configuration and source
references only, never frames). Safe source matching on restore: a window is matched by
application identity plus title similarity, and anything uncertain asks the user instead of
guessing, so a sensitive window is never restored by mistake. Detection and recovery for closed
windows, disconnected monitors, resolution and scaling changes, sleep and wake. Automatic
layout restore at startup.

**Tests.** Matching logic with adversarial cases. Simulated source loss against the fake
backend. On CI: close the source window and check the overlay enters "source lost" and recovers.

## Phase 9: Licensing and Free / Pro

**Includes.** License keys signed with Ed25519 and verified offline with a public key built
into the app. Activation screen. The 2-device limit is stated in the license terms and enforced
on trust, because an offline app cannot count devices. A single capability table in `ulo-core`
decides what Free and Pro allow, so gating lives in one place. The key generator is a separate
tool for the owner's website; its private key is never committed.

**How.** `ed25519-dalek`. Tests use a throwaway key pair generated at test time.

**Tests.** Valid, tampered, malformed and wrong-product keys. Every gated feature has a test in both tiers.

## Phase 10: Interactive mode

**Includes.** Opt-in per overlay. Forward clicks, scrolling and pointer movement from the
overlay to the matching point of the source window, with coordinate mapping through crop and
zoom. Permission guidance (Accessibility on macOS). Clear feedback where a source does not
accept forwarded input.

**How.** `SendInput` / window messages on Windows, `CGEvent` on macOS. Never bypasses
protected content or system security prompts.

**Tests.** Coordinate mapping property tests. Platform test with a helper window that records received input.

## Phase 11: Onboarding, permissions, updates, accessibility, polish

**Includes.** First-run onboarding. Permission checks with clear recovery instructions (Screen
Recording on macOS). Update check with the off switch, using signed update manifests. Full
keyboard and screen-reader pass. Reduced-motion support. Final empty and error states.
Privacy-safe logging: no window titles or screen content in logs.

**How.** Tauri updater plugin. The updater's signing key is generated by the owner later; until then updates are disabled in builds.

**Tests.** Permission-denied flows with a mocked permission service. Offline test: with networking blocked, every core feature works.

## Phase 12: Hardening and audits

**Includes.** Long-running soak test and leak checks (memory, GPU resources, handles). Stress
test with many overlays. Crash recovery: after a forced kill the app restarts cleanly with no
orphaned sessions. Performance audit against the Phase 1 baseline, with startup time and
installer size budgets. Security audit of IPC permissions and the content security policy.
Dependency and license audit, and generation of the third-party notices file.

**Done when.** No known leak, no open high-severity finding, all budgets met.

## Phase 13: Packaging and release readiness

**Includes.** A workflow, started by hand and never publishing, that builds the NSIS installer
for Windows x64 and the DMG for macOS ARM64. Install, launch and uninstall verification on the
runners. Signing and notarization are left to the owner, with a guide ([RELEASE.md](RELEASE.md)). A real-device test checklist, then the test pass on the owner's Windows PC,
and fixes for what it finds. User-facing documentation.

**Done when.** Unsigned installers pass verification and the Windows real-device pass is clean.

## Phase 14: Control by AI agents

**Includes.** AI agents on the same computer, such as Claude Code, can work with the app over
MCP. Pro only, off until the user switches it on, one removable key per agent. The app holds the
rules, whatever an agent tries:

| Without asking | Only with the user's yes | Never |
|---|---|---|
| Look at the overlays, layouts and apps | Click-through and interactive mode | See a picture of the screen |
| Create overlays, change place, size and look | Close, rename or re-point overlays the user opened | Click or type |
| Hide overlays, close those an agent created | Anything that reveals a sensitive overlay | Settings, shortcuts, license, updates |
| Switch privacy mode on | Cover more than half of a screen | Undo emergency recovery |
| Save new layouts, open saved ones | Replace or delete a layout | Answer the question to the user |
| | Read window titles | |

No answer is a no. Limits on speed, on the number of overlays and layouts, and on questions after
several refusals. Emergency recovery stops every agent until the user lets them go on.

**Done when.** The rules are tested one by one and through the real channel, the end-to-end test
runs an agent against the real app on Windows, and the helper answers from the installed app on
both systems.

## After release-ready

Done with the owner, outside the autonomous phases: Apple Developer account and a Windows
code-signing certificate, signing and notarization switched on, the updater key, the license
private key and the website checkout, a real-Mac test pass (macOS stays beta until then), and
the first public release.

## Periodic audits

Architecture, performance, security and dependency reviews run at the end of Phases 4, 8 and
12. Known-vulnerability checks run weekly in CI.
