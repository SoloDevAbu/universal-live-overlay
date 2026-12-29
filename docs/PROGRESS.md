# Progress

One short entry per phase, newest first. Details are in the pull requests.

## Phase 14: Control by AI agents (done)

- **AI agents on the same computer can work with the app** over MCP, for example Claude Code. Pro only
  and off until the user switches it on. The agent starts the app's own program with `mcp`, which
  passes calls on to the running app over a channel only the same user can open, with a key of its own.
- **The app holds the rules.** Everyday things happen at once; what lets clicks through, reveals,
  covers, closes or loses something needs a yes from the user; everything else does not exist for
  agents. The table is in [PLAN.md](PLAN.md#phase-14-control-by-ai-agents), the design in
  [ARCHITECTURE.md](ARCHITECTURE.md#control-by-ai-agents-phase-14).
- **The question** comes to the front without taking the keyboard, starts on "Don't allow", and no answer
  is a no. Emergency recovery stops all agents until the user lets them go on.
- **The AI agents screen** has the switch, the agents with their keys, the rules and what agents did.
- **Tests:** each rule in `ulo-core`, the channel and its keys in `ulo-agent`, whole conversations
  over the real channel in `src-tauri/src/ipc_tests/agents.rs`, the screens, an agent against the real app
  in the Windows end-to-end test, and the helper of the installed app on both systems.

**Known limits:**
- A program that controls the user's mouse and keyboard, or may write all their files, can get around
  the question. No app can prevent that. The user guide says so.
- An agent keeps the path of the program. Moving the app means adding the agent again.
- What an agent did is not kept after the app ends, on purpose: it holds names of overlays.
- Where the question appears next to full-screen programs has to be seen on real machines
  (DEVICE_TESTS.md).

## Phase 13: Packaging and release readiness (done, but for the owner's test)

- **Installers.** The workflow `Installers` builds the Windows installer (NSIS, for the current
  user, no administrator rights) and the macOS disk image from optimized builds. It runs by hand
  and on pull requests that change the packaging, keeps the installers as files of the run, and
  can publish nothing. A test build carries its number in its version and takes a test license
  that no real version accepts.
- **Checked on the runners, in the installed release build.** Windows, worked through the
  accessibility interface: silent install, no C++ runtime needed, the introduction, opening at
  sign-in, unlocking Pro, drawing a region with the real mouse and making it an overlay, closing to
  the tray, the single-instance guard, installing over the running app with the updater's
  arguments, installing a new version by hand, uninstalling with and without the data. macOS: the
  image, the architecture, the oldest system, the seal, only system libraries, start, second start, quit, replacing the app.
- **Guards.** No installer is made while `trusted-keys.txt` holds no key, or with the key of a test
  build (`scripts/release.mjs`, run by Tauri before bundling). The installer refuses Windows older
  than 10 22H2 and refuses to put an older version over a newer one, whose database it could not read.
- **A region can be drawn.** Until now it could only be typed as numbers. While drawing, the
  preview shows the whole source half transparent, and the page under it shows what is chosen
  (`DrawCropLayer.tsx`). The preview lets the mouse through, so no native code was needed.
- **The yellow frame on Windows 11.** The app now asks for the right to capture without it, as
  Windows wants, and writes a refusal to the log. Whether Windows grants it is a setting of the
  computer (Privacy & security, Screenshot borders). Checked on the runner: refused as it is set
  up, gone once allowed.
- **Documents:** [RELEASE.md](RELEASE.md) for the owner, [USER_GUIDE.md](USER_GUIDE.md) for
  customers, [DEVICE_TESTS.md](DEVICE_TESTS.md) for real computers.

**Changed from the plan:** the owner signs, notarizes, makes the keys and publishes. There are no
switched-off signing steps in the workflow; RELEASE.md says what to set.

**Known limits:**
- The disk image made on CI has no arranged window (Tauri leaves that out on CI machines). It
  works the same.
- An update from one version to the next needs the owner's key. What the updater does with the
  installer on Windows is checked, the download and the signature are covered by the tests of Phase 11.
- Nothing has run on real hardware yet. DEVICE_TESTS.md collects what every phase left open.

## Phase 12: Hardening and audits (done)

**Solved**
- An overlay of a whole monitor now comes to rest on a still screen on every Windows, not only
  from Windows 11 24H2 on. The note about it on the capture screen is gone.
- The tests that failed now and then. A window that was just opened could be refused by Windows
  for a moment: the capture asks again, which helps users too. One test looked at a picture
  before the source had painted. Benchmarks that a stalled machine makes worse are repeated.
- A saved layout that brings the app down at startup is left closed the next time, and the app
  says so.
- A panic in a released build ended the whole app, although the code was written to survive one.
  It does now, and every command answers. The emergency shortcut and privacy mode reach every
  overlay even when one window fails, and the user hears of one that could not be hidden.

**Checked from now on in CI** (see [CI.md](CI.md))
- Soak test on both systems: overlays opened, changed and closed at random, 24 at once.
- Crash recovery: the app is killed with an overlay open, twice, and starts cleanly.
- Budgets for the start, the interface and the installer.
- Third-party notices are complete. They are bundled and shown from Settings.

**Audits**
- *Security.* The window's permissions went from Tauri's default set to five calls, the content
  security policy forbids what the app does not use, and the window cannot leave the app's
  pages. The rules are in [ARCHITECTURE.md](ARCHITECTURE.md#what-the-window-may-do). The code
  that sends clicks to other programs, the input queue under a source that hangs, the license
  check, the updater, the log and the files opened by the system were read: no finding.
- *Dependencies.* No known vulnerability, every license within the policy.
- *Performance.* All benchmarks are within the tolerance of the Phase 1 baseline.
- *Architecture.* The layering holds: `ulo-core` names no system API, the platform crates know
  nothing of Tauri, and frames never leave the overlay thread.

**Accepted limits**
- Windows keeps one small handle for every capture ever started. A session ends that; nothing
  else can.
- macOS: an overlay window that is destroyed leaves about one overlay-sized buffer behind. Eight
  closed windows are kept for reuse, so this only concerns someone who opens and closes more
  than eight at once again and again. Seen on hosted Macs; to be measured on a real one.
- Comparing frames on older Windows was tested on a new Windows told not to say what changed.
  A real Windows 10 machine should confirm it.

**For Phase 13**
- `node scripts/check-budgets.mjs installer <file>` checks the installer's size.
- On real machines: the start time of the released app, an overlay of the whole monitor on
  Windows 10 with the task manager open, and the soak test (`ulo-bench soak --seconds 1800`)
  with a real graphics card, which also counts graphics memory.

## Phase 11: Onboarding, permissions, updates, accessibility, polish (done)

- First start: an introduction with the privacy promise, the macOS permission, the emergency
  shortcut and the two choices that matter (checking for updates, opening at login). It can be
  skipped and shown again.
- The macOS permission has one guide with every way to recover, in the introduction, on the
  capture screen and in the settings. The home screen says when it is missing.
- Update check with its off switch, signed packages only, one step at a time, never without the
  user. Builds have it switched off until the owner has made the key.
- A log file for support, without titles, names or screen content, and a button that opens its folder.
- Accessibility: every screen passes axe, tokens have the contrast of WCAG AA, contrast themes of
  Windows and "reduce motion" are respected, and the keyboard can skip the navigation.
- Tests: permission denied, refused and granted later, with a stand-in for the system; the core
  commands with a network that fails; the real updater against a local server with
  genuine, forged, damaged and older packages; the Windows end-to-end test runs with the app and
  its webview blocked by the firewall.
- The design is in
  [ARCHITECTURE.md](ARCHITECTURE.md#onboarding-permissions-updates-and-accessibility-phase-11).

**Known limits:**
- Replacing the installed app has only been tested up to the installer's start. The real thing
  needs an installer and two versions.
- Screen readers were not listened to. Names, roles, order and announcements are tested, but
  Narrator and VoiceOver need a person.
- Whether macOS reports a permission without a restart depends on its version. The guide offers both.

**For later phases:**
- Phase 12: the content security policy is unchanged; the update check runs in Rust and needs no
  exception in it. The updater brings reqwest and rustls into the binary: count them in the size
  budget. The log file is the place to look after a forced kill.
- Phase 13, before a release can update itself, together with the owner:
  1. Make the key with `pnpm tauri signer generate`. The private half and its password go to the
     owner's password store and the CI secrets, never into the repository. Whoever loses it can
     never update the copies that are out there.
  2. Put the public half and the address of `latest.json` into `plugins.updater`, and set
     `bundle.createUpdaterArtifacts`.
  3. Sign with the version recorded (`requireSignedVersion` refuses packages without it), and
     check it by updating from one build to the next on both systems.
  4. The first public version must already have the key, or its users have to update by hand.
- Phase 13, on real machines: the introduction on a Mac that has never seen the app, the
  permission given and taken away while it runs, an update from an older installed version
  with overlays open, Narrator and VoiceOver through the main flow, and a contrast theme.

## Phase 10: Interactive mode (done)

**Delivered**
- An overlay can be made interactive: clicks, double clicks, drags, scrolling and hovering on
  its picture go to the matching point of the source. The design, the rules for what is refused
  and why each system does it its own way are in
  [ARCHITECTURE.md](ARCHITECTURE.md#interactive-mode-phase-10).
- `overlay_update` takes `interactive`; `OverlayInfo` has `interactive` and `inputRefused`.
  `capture_status` has `inputPermission` and the capabilities `canForwardInput` and
  `inputNeedsPermission`. New command `input_request_permission`, new error code
  `inputPermissionDenied`.
- The switch is on the overlay's settings (`InteractiveSetting.tsx`), with the reason when a
  source did not take the last input and, on macOS, a dialog that explains the Accessibility
  permission before the system asks. An interactive overlay has one more floating control, which
  leaves the mode.
- It is part of Pro. The engine checks it when the mode is turned on.
- Windows: an overlay of a source that stands still is now always redrawn when it is resized,
  frozen or shown. Before, the source often did not answer when asked for its picture (found by
  tests of Phase 5 that passed only sometimes); now the capture is started anew in that case.
- Tests: property tests of the mapping and of the press bookkeeping (`ulo_core::forward`),
  engine tests on the fake backend, and on both CI machines a helper window in another process
  that writes down what reaches it.

**Known limits**
- The keyboard is not forwarded, and the source is not brought to the front. An app that takes
  clicks only while it is in front, or only from the real mouse, does not react. On macOS that
  is the left button in Safari's pages, for example; Chrome takes everything. The setting says so.
- A menu that a click opens appears at the source, not at the overlay. It is visible on an
  overlay of the whole monitor only.
- Windows: title bars and window frames, elevated programs and store apps are refused.
- macOS: the menu bar, the Dock, the desktop and password or permission prompts are refused.
  There is no public way to see that an app does not answer, so that case is not reported.

**Handover**
- Phase 11: onboarding must not ask for the Accessibility permission. It is asked for when the
  user first turns the mode on. After an update macOS can ask again when the signature changed.
- Phase 12: the security audit should look at `WindowInput` and `EventInput` (what is refused)
  and at the input thread's queue under a source that hangs. Add the switch to the end-to-end
  test if the flow is to be covered there. `BackendStats::captures_restarted` shows how often a
  motionless source on Windows needs a new capture, at one small system handle each.
- Phase 13, on real machines: the Accessibility prompt with the signed app, and clicks and
  scrolling in an Electron app, Office, Explorer, Finder, Safari and a video player (Chrome and
  Safari were tried on the CI Mac, with a page that writes down what reaches it);
  monitors with different scaling; a program run as administrator; hovering, where the source can
  flicker because the real pointer is elsewhere.

## Phase 8: Saved layouts and source recovery (done)

- Layouts can be saved, restored (in place of the open overlays or beside them), renamed,
  ordered, deleted, replaced with what is open, and looked into to take single overlays out.
  Each overlay's own shortcut is saved with it. "Restore the last layout" opens the one used last
  at startup. The design is in
  [ARCHITECTURE.md](ARCHITECTURE.md#saved-layouts-and-source-recovery-phase-8).
- A lost overlay gets its source back by itself when that is there beyond doubt: a window that
  is opened again, a monitor that is plugged in again, a capture that died. Anything uncertain
  is left to the user, who picks from a list ("Reconnect" on the Overlays screen).
- Both systems report changed monitors and waking up, and put overlays back in their place. An
  overlay whose monitor is gone moves within reach and returns with the monitor.
- Tests: matching with adversarial titles, doubles, twins and crops; simulated losses against
  the fake backend; commands across a restart; on the CI machines a window of another process
  closed and opened again, saved overlays, and a reported monitor change. The end-to-end test
  saves, removes and restores a layout.
- Saving, changing and opening layouts is part of Pro, and so is opening the last one at startup.
  Looking at layouts, renaming, ordering and deleting them is not limited. The engine applies the
  rules for a new overlay to a saved one, too.
- Performance: nothing runs while no overlay is lost, except a look at the title of each captured
  window once a second (every 5 seconds while hidden). The frame path is unchanged.

**Known limits:**
- A source without an identity is never matched by itself: on macOS a program without a bundle
  identifier or a display without hardware numbers, on Windows a monitor without a device path.
- An application that changes its title all the time (a browser with other tabs) is matched
  only while the title is the saved one. The user picks the window otherwise. A title that
  changed in the last second before the window closed is not noticed.
- macOS: that two displays are equal and have no serial numbers shows only once both have been
  connected at the same time since the app started. Before that, one can pass for the other.
- A window reopened with exactly the title of the closed one counts as the same window, though
  its content can differ. That is the match the plan asks for; a user who does not want it
  removes the overlay or freezes it.
- macOS: after the scaling of a display changes, the pixel size the engine has recorded for an
  overlay can differ from the window's until the overlay is moved or resized next.
- Real sleep, a pulled cable and mixed scaling cannot be produced on CI. They are simulated.

**For later phases:**
- Phase 11: onboarding can say that layouts keep names of windows on this computer. The
  row menu (`components/ui/Menu.tsx`) and the reconnect dialog are new for the accessibility
  audit. An update that restarts the app gets the overlays back only from a saved layout.
- Phase 12: a layout that crashes the app at startup would do so at every start. Think about a
  marker that skips the automatic restore after a start that did not finish. Also measure the
  30-second look for lost sources with many windows open, and the memory of overlays that wait.
- Phase 13, on real machines: unplug and replug a monitor with overlays on it, a dock with
  two identical monitors, change scaling and resolution, sleep and wake, windows on
  another virtual desktop or Space, store apps, a remote desktop session.

## Phase 9: Licensing and Free / Pro (done)

- **License keys** are signed with Ed25519 and checked on the computer, with public keys built
  into the app (`crates/ulo-license`). The key text is stored; it is checked at every start.
  Commands: `license_status`, `license_activate`, `license_remove`.
- **The tool that makes keys** is `scripts/license-keys.mjs`, for the owner's website. It needs
  only Node.js. How to use it, the format, and how to change what Free and Pro include are in
  [LICENSING.md](LICENSING.md).
- **One table** in `ulo_core::plan` decides what each version includes. The engine enforces it
  for overlays, the commands for settings and shortcuts. The rules only refuse switching
  something on: hiding, closing, click-through off and emergency recovery always work, and
  removing a license keeps everything that was set up. The design is in
  [ARCHITECTURE.md](ARCHITECTURE.md#free-pro-and-license-keys-phase-9).
- **License screen**, linked at the foot of the sidebar: enter a key, purchase number, remove
  the key from the device, the 2-device rule, and what each version includes. Elsewhere, what
  is part of Pro is marked and links there.
- **Controls that were missing** in the interface, which the engine had since Phase 5: rounded
  corners, border, shadow, background, fit, keep proportions, magnification and its position,
  snapping per overlay, controls on the overlay, sensitive, and privacy mode. The settings
  "Snap while dragging" and "Snap distance" now reach the engine; they had no effect before.
- The capture preview is marked `preview` in the engine. It does not count as an overlay, and
  lists leave it out by that mark.
- Tests: valid, changed, cut, foreign and wrong-product keys; the same example keys checked by
  the app and by the tool; every limited feature in both versions, in the engine, the commands
  and the screens. The end-to-end test unlocks Pro with a key it makes for the run.

**How the pricing table was read,** where it left room: a whole monitor is an "advanced capture
mode" and part of Pro (a region that covers all of it, too), a smaller region is free. All three refresh rates are free;
capture resolution and the automatic slow-down are the "advanced performance controls". A free
user can switch default shortcuts off and reset them, choosing other keys is Pro, and the
emergency shortcut can always be changed. The one free overlay counts while hidden, too.

**The owner has to do or decide before the first release** (details in
[LICENSING.md](LICENSING.md)):
- Make the signing key, keep the private half safe, and put the public half in
  `crates/ulo-license/trusted-keys.txt`. **Until then the app accepts no key.**
- Free version, or pay before the first use. Built with a free version; the change is one value.
- The website's address, for a "Buy Pro" link on the License screen. There is no link or price
  in the app yet.
- The website part: make a key after payment, send it, and send it again on request.
- The license terms (2 devices, refunds, updates). A key cannot be taken back once sent.

**For later phases:**
- Phase 11: onboarding can mention the license screen (`LICENSE_ROUTE`), never as a condition.
- Phase 13: a release build must fail when `trusted-keys.txt` holds no key.

## Phase 5: Overlay window behaviour (done)

- The user can take hold of an overlay: drag its body to move it, an edge or a corner to
  resize it, with an optional aspect lock. A moved or resized overlay snaps to the free area
  of each monitor and to the edges of other overlays. Holding Alt (Option on macOS) turns
  snapping off for the drag, Shift flips the aspect lock. The arithmetic is shared and pure
  (`ulo_core::snap`, `interact`, `desktop`); each backend only feeds it and moves its window.
  The design is in [ARCHITECTURE.md](ARCHITECTURE.md#overlay-window-behaviour-phase-5).
- Look, per overlay: corner radius, border, background, shadow (`OverlayStyle`), fit
  (contain, cover, stretch), magnification up to 16 times and pan (`ViewSpec`). Corners,
  border, background, fit and zoom are drawn in the one draw call of the frame on the GPU, so
  they cost no copy and no second pass. The default is the bare picture, fitted whole
  (contain).
- Floating controls (freeze, let the mouse through, close) show while the pointer rests on an
  overlay. A press is reported to the engine as `ControlPressed`, and the engine does what the
  control stands for.
- Mixed DPI: an overlay keeps its logical size when it moves to a monitor of another scale,
  and border, corners, controls and the snapping distance are logical lengths. macOS displays
  of different scales are laid out anew in desktop pixels so that no two overlap
  (`DesktopLayout::from_logical`).
- Privacy mode (`privacy_mode_get`, `privacy_mode_set`): overlays marked `sensitive` leave
  the screen while it is on and come back after. A sensitive overlay is also kept out of other
  applications' captures where the system can do that. A window that refuses to hide is asked
  again and is not reported as hidden until it is. `overlays_bring_on_screen` moves overlays
  that are out of reach (a monitor was unplugged, or the overlay is behind the taskbar) into
  the free area of a monitor; it needs no capture permission.
- A frozen overlay is drawn again from the frame it stopped on when its size or look changes.
- A crop is exact: an enlarged picture no longer shows a trace of the pixels next to the crop
  (this was so since Phase 1 on both systems).
- New window attributes are reset when a pooled window is reused, on both systems.
- Tests: property tests for snapping, aspect lock, fit and zoom, and monitor layouts with mixed
  scales (`ulo-core`, on every system). On the CI machines, on real windows: every window
  attribute set and read back, pixels of corners, border, background, fit and zoom, a reused
  window, drag, resize, snapping, the controls, a frozen overlay with a new look, and privacy
  mode. Windows tests post real mouse messages to the overlay window; macOS tests enter where
  a mouse event's position is known (`MacBackend::pointer`), because the CI Mac has no way to
  send mouse events.
- Performance: the benchmarks of Phase 4 run unchanged and within their baselines. The look
  is part of the existing draw call. On Windows a bare overlay is drawn by a plain shader, as
  before this phase; corners and border use a second one. Nothing new runs while the pointer
  is away from the overlays.

**Known limits:**
- Until its first frame an overlay is transparent on Windows and black on macOS.
- The transparent area outside a round corner still takes clicks.
- Windows: the shadow is a second, click-through window below the overlay. It is hidden while
  the overlay is resized by hand and returns when the button is let go.
- macOS: the shadow is the system's own. Whether it follows round corners exactly has to be
  looked at on a real Mac (Phase 13). There are no diagonal resize cursors before macOS 15, and
  the cursor may not change while another application is in front.
- macOS: at most two frozen overlays of one source keep their frame for a later change of
  size or look. A third keeps its picture as it was until it runs again. Each kept frame is
  one of the six buffers the capture cycles through.
- Windows: an overlay frozen while its source stands still gets the frame it keeps from a new
  capture of the source (Phase 10). If that takes over 300 ms it keeps no copy, and a later
  change of its size or look is not drawn until it runs again.
- From macOS 15 on, a sensitive overlay cannot be kept out of recordings
  (`can_exclude_from_capture` is false). Privacy mode, which hides it, works everywhere.
- Mixed-DPI behaviour, the shadows and the cursors are tested with simulated monitor layouts
  and on single-monitor CI machines only.

**For later phases:**
- Phase 6: `OverlayConfig`, `OverlayPatch` and `CreateOverlay` have `style`, `view`,
  `aspectLocked`, `snap`, `showControls` and `sensitive`; `OverlayInfo` has
  `hiddenByPrivacyMode`. Limits are `CORNER_RADIUS_MAX`, `BORDER_WIDTH_MAX`, `ZOOM_PERCENT` and
  `PAN` in `ulo-core`. The user can now move, resize, freeze, close an overlay and turn on
  click-through on the overlay itself, so lists must follow the engine's events. A
  click-through overlay shows no controls: the way back is the app or a shortcut.
- Phase 7: bind shortcuts and tray items to `privacy_mode_set` and
  `overlays_bring_on_screen` (emergency recovery), and to click-through off. Avoid global
  shortcuts that are only Alt or Shift with a mouse button.
- Phase 8: `style`, `view`, `aspect_locked`, `snap`, `show_controls` and `sensitive` are part
  of `OverlayConfig` and belong in a saved layout. Privacy mode is engine state, not saved.
- Phase 9: a region picker can use `DesktopLayout` for monitor geometry on both systems.
- Phase 12: measure the cost of the style on a real GPU (the CI machine renders in software,
  where a first version with one shader for everything doubled the CPU figures); on Windows
  the frame an overlay freezes on is copied once (one source-sized texture per frozen
  overlay), and a held capture frame halves the capture rate, so never keep one.
- New backends or fakes: `CaptureBackend::desktop_layout` has a default (`None`).
- Phase 13: on real hardware check two monitors of different scales (an overlay dragged
  across, snapping at the seam), the shadows, and the cursors.

## Phase 6: Product screens wired to the engine (done)

- The screens run on the generated types and the commands. The draft `Overlay` and `Settings`
  types, `overlayFromInfo` and the local store actions are gone; `src/ipc/models.ts` only
  keeps the draft of a saved layout for Phase 8.
- **Settings** come from the settings commands and the real `Settings` type, with every field
  on the screen and a reset. Nothing but a first-paint hint for the appearance is kept in the
  webview any more.
- **Capture selector:** real windows and monitors, read when the screen opens and on Refresh;
  a live preview that is a native overlay over the preview box; a crop kept inside the source;
  the macOS permission flow with the restart wording; the note about monitor overlays on
  Windows before 11 24H2.
- **Overlay manager:** rename, opacity, always on top, click-through, refresh rate, pointer,
  hide from screen sharing (with what Windows does while a monitor is captured), freeze, hide,
  duplicate, remove, and reconnect for a lost source with its reason.
- **Database status** is shown to the user and confirmed as seen only after they answered.
- Tests: 223 frontend tests against an in-memory stand-in for the native side
  (`src/dev/fakeBackend.ts`), and an end-to-end smoke test of the real app on the Windows
  runner (`scripts/e2e-smoke.mjs`, see [CI.md](CI.md#end-to-end-test)). No Rust code changed.

**Known limits:**
- The crop is set with numbers only. (Since Phase 13 it can be drawn on the preview.)
- The preview is placed with the main window's position and scale. On a desktop with mixed
  display scales on macOS it can sit slightly off (see Phase 4M's note on mixed scales);
  Phase 13 checks it on real hardware.
- The preview is an engine overlay named "Preview" whose id only the interface knows. It
  exists only while the capture screen is open with a source chosen, but a tray list or a
  hide-all built in Rust would count it.
- The note about monitor overlays on older Windows is shown on every Windows, because the
  interface cannot see the Windows build. `AppInfo` would need the build number to hide it.

**For later phases:**
- Read overlays in the interface with `useOverlayList()` from `src/stores/overlays.ts`, which
  leaves the preview out. New commands get an answer in `src/dev/fakeBackend.ts`, or tests
  and `?demo` fail on them.
- Phase 5: new `OverlayConfig` fields (appearance, zoom) need controls in
  `src/features/overlays/OverlaysScreen.tsx`, and `duplicate` in the overlays store must copy
  them. A drag or resize by the user arrives through `overlays:changed` and needs nothing here.
- Phase 7: the capture screen reads `?source=window|region|monitor` from the address, for a
  tray entry or shortcut that opens it.
- Phase 8: replaces `src/stores/layouts.ts` and the draft `Layout`; "Restore" on Home and on
  the layouts screen is still a placeholder that only shows a toast. `restoreLastLayout` is
  saved but not applied.
- Phase 9: a refused `overlay_create` (overlay limit of the Free tier) needs its own error code
  and wording in `src/lib/errors.ts`.
- Phase 12: add the end-to-end steps for new flows to `scripts/e2e-smoke.mjs`.

## Phase 7: Shortcuts, tray, emergency recovery, startup (done)

**Delivered**
- Global shortcuts through the global-shortcut plugin: emergency recovery, hide or show all,
  new capture, click-through and freeze for the overlay under the pointer, and one optional
  shortcut per overlay. Commands `shortcuts_list`, `shortcut_set`, `shortcut_reset`,
  `shortcuts_reset_all`, `shortcuts_set_recording`, events `shortcuts:changed` and
  `shortcuts:recorded`, and the Shortcuts screen on top of them.
- Final spelling and defaults (see ARCHITECTURE.md, "Shortcuts, tray and startup"):
  Ctrl+Alt+Shift with Backspace, H, N, T, F.
- Emergency recovery as one engine-level step, from the shortcut, the tray and the command
  `overlays_emergency_recover`. It does not need the webview.
- Tray icon with Open, New capture, Hide or show all, Emergency recovery, Quit.
- Single-instance guard, launch at startup, start minimized, close to tray, clean quit.
- Tests: spelling and conflict rules (`ulo-core`), the service against a fake hotkey table,
  the actions against the fake backend (after emergency no window is visible or
  click-through, also when the backend fails), IPC tests for every new command, screen tests
  against a mocked native side.

**Not verified here, for Phases 12 and 13 (real hardware)**
- The tray icon, the single-instance guard, closing to the tray, and the startup entry were
  only run through stand-ins in tests; CI has no desktop session to click in. On Linux the
  real hotkey path was run by hand (a key press shows the hidden window).
- "Under the pointer" on a Mac with displays of different scaling: the pointer is compared
  with overlay frames in points, where the window really is. Since Phase 5 the displays are
  laid out in desktop pixels without overlap, so a frame belongs to one display. Unit-tested,
  never run on such a setup; Phase 13 needs a Mac with two differently scaled displays.
- Keyboards with AltGr on Windows (Polish, US-International and others): Windows reports
  AltGr as Ctrl+Alt, so AltGr+Shift+N or T triggers the default shortcut and the letter is
  not typed. Known and not solved: every Ctrl+Alt combination has this on some layout, and
  the other modifier sets collide with Windows or with other programs. People on such a
  layout can change the keys on the Shortcuts screen. Phase 13 should try it on a real
  AltGr layout and decide whether the defaults need to differ there.
- Windows keyboard layouts other than US: the layout lookup is unit-tested with made-up
  layouts; CI only has the US layout. The Shortcuts screen still shows the US name of a key
  (the key labelled Z on a German keyboard shows as Y); showing the layout's own label is open.
- Whether Command+Q on macOS passes through `RunEvent::ExitRequested` (overlays closed first)
  or ends the process directly.
- macOS has no Insert key and may refuse F21 to F24; such a combination is reported as
  `shortcutUnavailable` when it is saved.

**For later phases**
- Phase 6 and later: `emergencyRecover()` in `src/ipc/commands.ts` is there for a button.
  `ShortcutInfo.status` `unavailable` means another program holds the keys.
- Phase 6: close to tray, launch at startup and start minimized read the stored settings
  (`settings_update`), not the Settings screen's local store. Until the screen saves through
  the commands its switches for them do nothing. `settings_update` now fails with nothing
  saved when the system refuses the startup entry, so the screen must show that error and
  put the switch back. "Start minimized" (`startMinimized`, off by default) has no row on the
  screen yet, and it only applies to a start by the system (`--autostart`), so the text
  "Starts in the background" under "Open at login" is only true with it on.
- Phase 8: an overlay's shortcut is tied to its `OverlayId` and is dropped at every start. To
  keep it across restarts, a restored overlay needs its shortcut stored with its layout or
  configuration and set again with `ShortcutService::set` after the overlay exists. Restoring a
  layout at startup must respect `--autostart` the same way the window does.
- Phase 9: custom global shortcuts are a Pro feature in the pricing table; nothing limits them
  yet. The emergency shortcut must stay free and changeable.
- Phase 11: `Job::Quit` is the only clean way to end the process (it closes captures first);
  an update that restarts the app should go through it.
- Phase 12: logging has no subscriber yet, so the warnings here go nowhere.
- Any new tray or shortcut action: add a `ShortcutAction`, handle it in `actions.rs`, never
  call the engine from the handler.

## Phase 4W: Windows capture engine (done)

- `ulo_platform_windows::WindowsBackend` implements the Phase 4C contract, and
  `platform/windows.rs` returns it, so overlays can be created on Windows. The contract itself
  did not change. The design is in
  [ARCHITECTURE.md](ARCHITECTURE.md#windows-engine-backend-phase-4w).
- One overlay thread owns the graphics device, the overlay windows, their swap chains and the
  captures. Each source has one capture session, whatever the number of overlays. A frame that
  the pacer does not admit yet is kept and drawn when it is due, so a slow overlay shows the
  newest frame and never an old one. Hidden and frozen overlays draw nothing, and a session
  nobody watches has its capture closed until an overlay wants it again.
- Released windows go back to a pool of 8 with their buffers shrunk and cleared.
- Source list: monitors and capturable windows, without the app's own windows and without tool
  windows, cloaked windows and the desktop shell.
- Opacity, click-through, always on top and exclusion from other captures are applied by the
  backend. Device loss rebuilds the device and every swap chain and ends all sessions with
  `DeviceLost`.
- An overlay of a monitor would redraw a still screen for ever, because its own frames make
  the system report the monitor as changed. On Windows 11 24H2 and later the backend sees
  that and stops. Older Windows is solved in Phase 12.
- Tests on the CI runner with real capture: sharing and release, an empty reused window, hidden
  and frozen overlays, the 15 FPS limit, a closed source, a refused source, simulated device
  loss (also with a frozen overlay), a monitor overlay on a still desktop, 40 create and close cycles without growth, and a separate screen capture that sees an
  overlay when allowed and not while the app captures a monitor.
- Benchmarks `engine_window_720p_60_x1`, `x4` and `x8` (overlays of one 720p window at 60 FPS
  on one session; CI runner, debug build, software rendering, FPS per overlay, medians of
  three runs):

  | Overlays | CPU | FPS | Latency p50 | Latency p95 | Memory |
  |---|---|---|---|---|---|
  | 1 | 5.9 % | 48.4 | 11.7 ms | 28.9 ms | 5.8 MB |
  | 4 | 14.0 % | 43.8 | 13.1 ms | 32.6 ms | 6.1 MB |
  | 8 | 24.5 % | 44.6 | 12.8 ms | 32.0 ms | 6.5 MB |

  The runner has no GPU and its compositor shows about 46 to 51 FPS for any 60 FPS source, so
  these say that eight overlays cost about four times one, not what a real PC will show.

**For later phases:**
- Phase 5: the backend already applies opacity, click-through, always on top and exclusion from
  `SurfaceSpec`. Dragging and resizing must move the window ourselves and report
  `SurfaceMoved`; `OverlayWindow` has no caption or sizing border. A DPI change no longer
  resizes an overlay (it keeps its pixel rectangle), so what an overlay does when it moves to
  a monitor with another scale is Phase 5's decision.
- Phases 5 and 6: while any monitor is being captured, every overlay is excluded from all
  captures, also those whose setting says otherwise, because an overlay inside its own source
  would repeat itself. The setting applies again when the last monitor capture stops. The
  interface should say so next to that setting.
- Phase 6: before Windows 11 24H2 an overlay of a whole monitor draws all the time (see Phase
  12 below). The interface should say so where a monitor is picked on those systems.
- Phase 6: monitors are named "Display 1", "Display 2" in the system's order; a window's
  `app_name` is the program's file name without ".exe". There is no event when the list of
  sources changes, so the picker asks again when it opens. Window titles are in the source
  list only and never in logs.
- Phase 7: every backend call waits for the overlay thread. Shortcut and tray handlers run on
  the main thread, so they must hand over to a worker before calling the engine (the commands
  already do, as `#[tauri::command(async)]`).
- Phase 12: before Windows 11 24H2 (this includes all of Windows 10) an overlay of a whole
  monitor never goes idle: it draws at its refresh rate even when the screen stands still.
  Window overlays are not affected. A fix needs a way to tell the overlay's own frames apart
  without the system's help, and a real Windows 10 machine to check it on.
- Phases 12 and 13: all numbers above are from software rendering. Open on real hardware: GPU
  memory, whether `MinUpdateInterval` lowers capture cost for slow overlays, more than about
  60 overlays drawing at once (past that the loop falls back to polling), and a real device
  loss (only a simulated one is tested).

## Phase 4M: macOS capture engine (done)

- `ulo_platform_macos::MacBackend` implements the Phase 4C contract, and the macOS app now
  creates real overlays (`src-tauri/src/platform/macos.rs`). The contract in `ulo_core::engine`
  was not changed. How it works is in
  [ARCHITECTURE.md](ARCHITECTURE.md#macos-backend-phase-4m).
- One ScreenCaptureKit stream per source and cursor choice, shared by all its overlays. Each
  overlay is paced by its own `FramePacer` and drawn on its own queue, so a slow overlay holds
  up neither the capture nor its neighbours. Hidden and frozen overlays do no GPU work.
- Rate, resolution scale and cursor changes reconfigure the running stream. A session without
  demand drops to one frame in five seconds. A source that stands still costs nothing, and
  after ten seconds the process gives up its live activity until the next frame.
- A closed window, a disconnected display and a resized source are found by a one-second
  watch, because ScreenCaptureKit reports none of them reliably.
- Tests on the CI Mac (`crates/ulo-platform-macos/tests/engine.rs`, 11 tests): several
  overlays on one source make exactly one session and everything is released; pacing
  (115 frames at 60 FPS next to 30 at 15 FPS in two seconds); frozen and hidden; move, resize,
  crop; pool reuse; churn; missing sources; a real display capture shared by two overlays; a
  real window captured, resized and closed.
- Code review: three passes, 13 findings, all fixed before merging.

**Benchmarks** (CI Mac, virtual display, debug build, one 720p source at 30 FPS through the
engine; these catch regressions and are not what a real Mac achieves):

| Overlays | FPS each | Dropped | CPU | Latency p50 / p95 | GPU memory | Process memory |
|---|---|---|---|---|---|---|
| 1 | 30.3 | 0 % | 3.1 % | 1.4 / 1.9 ms | 23 MB | 118 MB |
| 4 | 30.0 | 0 % | 6.0 % | 1.4 / 3.0 ms | 67 MB | 121 MB |
| 8 | 30.0 | 0 % | 11.5 % | 4.1 / 18.0 ms | 127 MB | 127 MB |

Each added overlay costs about 1.2 % CPU and 15 MB of GPU memory (its own drawables); the
capture itself is paid once. In one of the two measured runs the runner stalled during the
one-overlay scenario (16 FPS, with four and eight overlays unaffected in the same run); the
table is the run without a stall. The scenarios are in the baseline as `engine_720p_30_x1`,
`_x4`, `_x8` and `engine_churn_100`.

**The overlay leak is contained, not fixed.** Opening and closing 100 overlays through the
engine grows memory by 0 MB (twice measured), against 52.6 MB for the same churn without the
pool (`session_churn_100`, unchanged). 140 open and close cycles used one window: one created,
139 reused, none destroyed. The leak itself is still there: a window that is really destroyed
still leaves about one overlay-sized buffer. That now happens only when more than eight
overlays are closed at once (the pool holds eight) or a window could not be emptied.

**Not proven here, for Phase 13 on a real Mac:** the permission-refused path (the runner
already has Screen Recording permission), protected content, more than one display, mixed
scales, a display that sleeps or is unplugged, whether the leak exists on real hardware,
and real performance numbers.

**For Phase 5 (window behaviour):**
- `MacSurface::apply` gets the whole `SurfaceSpec` and acts only on what changed. New window
  attributes belong in `apply_to_panel` in `backend.rs` and must be set again on a pooled
  window, which keeps every property of its last user until told otherwise.
- Dragging and resizing must go through `OverlayPatch` bounds so the engine's state stays the
  truth. A panel is a borderless non-activating `NSPanel`; all AppKit work goes through
  `main_thread::on_main` and never blocks the main thread on the GPU.
- Mixed scales are the open part: desktop pixels are each display's points times its own
  scale, so the pixel rectangles of displays with different scales can overlap, and a frame is
  placed on the first display whose reported bounds hold it. `desktop.rs` is the one place for
  this. A captured window's scale is fixed when its session starts; moving it to a display
  with another scale keeps the old resolution until the capture restarts.
- Privacy mode: `can_exclude_from_capture` is true only before macOS 15. From macOS 15 on,
  ScreenCaptureKit recorders show windows marked `NSWindowSharingNone` anyway, so on those
  systems privacy mode can only hide the overlay. Overlays never appear in the app's own
  display captures on any version.
- Magnification is a crop: `SurfaceSpec.crop` is already drawn on the GPU without restarting
  the capture.

**For Phase 6 (screens):**
- `sources_list` needs Screen Recording permission for windows; monitors are listed without
  it. With permission missing, `capture_status` says so and `capture_request_permission` opens
  the system prompt once; after a refusal the user must go to System Settings, and macOS only
  applies a new grant after the app restarts. The screens need that wording.
- A window that is minimized or on another Space is listed as minimized and can be captured,
  but may send no frames until it is on screen (not measured on the runner). The list is
  cached for half a second; do not poll it faster than once a second.
- A lost source arrives as `overlays:changed` with the overlay in its lost state within about
  one second of the window closing. Reconnecting to a window that is gone fails with
  `SourceNotFound`.
- The capture selector's live preview should be an ordinary overlay surface (a native window
  placed over the webview), not frames sent to the interface.
- Every engine command may wait up to five seconds for the main thread and then fail; treat
  that failure as retryable.

**For Phase 7 (shortcuts, tray, emergency):**
- The emergency action should go through the engine (`OverlayPatch` with `visible: false` and
  click-through off for every overlay); the backend needs nothing new. Hiding stops all GPU
  work for that overlay, and when every overlay of a source is hidden the capture drops to one
  frame in five seconds and the live activity is released.
- Engine calls must not be made on the main thread while it is blocked: tray and shortcut
  handlers run on the main thread, so hand the work to a worker thread as the commands do.
- Quitting: dropping the engine closes sessions and windows; let it finish before the process
  exits so ScreenCaptureKit streams are stopped cleanly.

**For Phase 8 (layouts):** `stable_key` of a display is its vendor, model and serial number
(two identical monitors without serial numbers share a key); `app_key` is the bundle
identifier. Window ids do not survive the window, so match windows by `app_key` and title.

## Phase 4C: capture engine contract (done)

- `ulo_core::engine`: the platform traits (`CaptureBackend`, `CaptureSession`, `OverlaySurface`),
  source descriptions, the overlay configuration, the lifecycle state machine, the session
  manager that shares one capture per source, frame pacing with adaptive slowdown, a window
  pool, and the `Engine` that ties them together. The rules are in the module documentation
  and summarized in [ARCHITECTURE.md](ARCHITECTURE.md#capture-engine-phase-4c).
- A fake backend that keeps the same books as a real one and lets tests play the system:
  deliver frames, close a source, refuse a capture, fail any call.
- Commands `capture_status`, `capture_request_permission`, `sources_list`, `overlay_list`,
  `overlay_create`, `overlay_update`, `overlay_close`, the event `overlays:changed`, their
  generated TypeScript types and typed wrappers in `src/ipc/commands.ts`. The interface asks
  `overlay_list` once when it starts and follows the event from then on.
- Tests: lifecycle, sharing, demand, pacing, pooling and every error path against the fake
  backend; the commands by name through Tauri's mock runtime.
- Windows and macOS have their backends since 4W and 4M.
  Debug builds on Linux run on the fake backend.

**For 4W and 4M** (each track owns its platform crate and its one file in `src-tauri/src/platform/`):
- Implement the three traits in the platform crate and return the backend from
  `create_backend` in `platform/windows.rs` or `platform/macos.rs`. Nothing else in
  `src-tauri` or `ulo-core` needs to change. If a track finds it must change the contract, it
  says so in its pull request, because the other track is built on the same one.
- Backend, sessions and surfaces must be `Send`. The engine calls from worker threads only, so
  a backend may block on the main thread (AppKit) or its overlay thread (Win32). Events go
  through the `EventSink` given to `create_backend`; sending must not block or call back.
- Keep one `FramePacer` per connected surface and ask it before any GPU work; skip hidden and
  frozen surfaces before that. A session with `demand: None` must cost nothing and must not be
  ended. Apply `AdaptiveRate` where a still source costs something (macOS: idle samples,
  `LiveActivity`, timers).
- `release_surface` must pool the window (`SurfacePool`), and a reused window must show nothing
  of its earlier content. This is what keeps the macOS overlay leak from growing.
- `list_sources` leaves out the app's own windows and windows known to be refused, and
  `start_session` returns `SourceRefused` for the rest. Fill `stable_key` and `app_key`: Phase 8
  matches saved layouts with them.
- Overlays must never appear in the app's own captures, whatever `exclude_from_capture` says.
- Report `SessionEnded` once per ended session and keep the session object valid until
  `stop_session`. After device loss, rebuild device and surfaces inside the backend and report
  every session with `DeviceLost`.
- `CaptureSession::ended` must answer at once, from a flag the capture callback sets: the
  engine asks it before letting a new overlay join a session, because the `SessionEnded`
  event is handled later on another thread.
- `src-tauri/src/ipc_tests.rs` runs the commands on the fake backend on every system, so it
  keeps passing. Add the platform integration tests the plan lists (several overlays on one
  source, exactly one session, everything released) and the 1, 4 and 8 overlay benchmarks.
- A new overlay without a position is kept on a monitor by the engine, using `list_sources`.
  Report a minimized window's bounds as the system gives them.
- `OverlaySurface::apply` receives the whole wanted state each time. Act only on what differs
  from the last one applied, so a size change does not also move or re-show the window.
- `connect` to a session that has ended must fail and leave the surface as it was.
- Without `can_hide_cursor`, the engine keys every session with the cursor shown, so both
  cursor choices share one capture. Set the capability truthfully.
- The engine fits a saved crop into the source size the session reports, and passes on a new
  size after `SourceResized`. `source_size` must be right as soon as `start_session` returns.
- After `DeviceLost` the engine restarts each capture once and stops at the first failure;
  the overlays left show "source lost" until the user reconnects them.
- `app_info.captureSupported` is the backend's `BackendCapabilities::capture_supported`; there
  is no separate `is_capture_supported` in `src-tauri/src/platform/` any more.

**For later phases:**
- Phase 5 adds appearance and zoom as new fields of `OverlayConfig` (with `#[serde(default)]`)
  and `SurfaceSpec`, and reports user drags and resizes with `BackendEvent::SurfaceMoved`.
- Phase 6 replaces the draft `Overlay` type and `overlayFromInfo` in `src/ipc/models.ts` with
  `OverlayInfo`, and the local store actions with the overlay commands. `sources_list` is
  called on demand; there is no event for a changed source list yet.
- Phase 7: the emergency action and tray handlers run on the main thread and must hand over
  to a worker thread before touching `EngineHost`. Hide-all is `overlay_update` per overlay
  today; add an engine method if one call is needed.
- Phase 8 mirrors `OverlayConfig` into `storage.overlays()` and restores from it. Nothing is
  written to the database for overlays yet. `Engine::reconnect_overlay` and `overlay_update`
  with a `target` are the hooks for recovery.
- Phase 9 limits the number of overlays for the Free tier; the engine has no limit.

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
