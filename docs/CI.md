# CI

GitHub Actions on free standard runners (the repository is public). The goal is the fewest
minutes that still run every test that matters.

## Workflows

| Workflow | Runs when | What it does |
|---|---|---|
| `ci.yml` | Pull requests | All validation. |
| `cache-seed.yml` | Push to `main` that changes `Cargo.lock`, a `Cargo.toml` or the toolchain | Compiles dependencies and saves the build cache. No tests, no lints. |
| `installers.yml` | By hand, and on pull requests that change the packaging | Builds the unsigned installers and checks them on both systems. Publishes nothing. |
| `audit.yml` | Weekly | Known-vulnerability check of Rust and npm dependencies. |

## How minutes are kept low

- **Nothing is validated twice.** `ci.yml` does not run on `main`. What passed on the pull
  request is not run again after the merge.
- **Jobs run only for what changed.** A documentation-only pull request runs no build at all.
  A change to the frontend alone runs the Frontend job and the Windows leg of the desktop job
  with only the end-to-end test in it (no lints, Rust tests, benchmarks or macOS).
- **One Rust compile per system.** The workspace is compiled only on Windows x64 and macOS
  ARM64, the systems the app ships on. Lints and tests share that compile. The Linux jobs do
  only cheap checks: formatting, license policy and the frontend.
- **Superseded runs are cancelled** when a new commit is pushed to the same pull request.
- **Caching.** GitHub lets a pull request read caches saved on `main` but not caches from
  other pull requests. So pull requests only read the Rust cache, and `cache-seed.yml` saves
  it on `main`, only when dependencies changed. This is the one thing that runs after a
  merge, and it costs less than the cold builds it prevents.
- **No debug info** in CI builds, which shortens compile and link time.

## Merge rule

`CI result` is the single check to wait for. It is decided by `scripts/ci-gate.sh`:

- It passes only when every job that had to run succeeded, each matrix leg included.
- A job skipped because its files did not change is fine.
- A job that failed, was cancelled, timed out or never got a runner fails it. So does a job
  that had to run but was skipped.

The script reads each job's own conclusion from the GitHub API, because the workflow's
`needs.*.result` can report success for a matrix when one leg was cancelled before it started.
`scripts/ci-gate.test.sh` tests the script and runs first in the same job.

A new job must be added to `needs` of `ci-ok` and to `EXPECTATIONS` in the script.

When a job was cancelled for lack of a runner, re-run the failed jobs once. Because CI does
not run on `main`, a pull request should be up to date with `main` when another merge touched
the same area.

## Benchmarks

The desktop job builds the harness with `cargo build --workspace --bin ulo-bench` and runs
`ulo-bench run --check`. Building with `--workspace` makes Cargo resolve features exactly as
in the lint and test steps, so their build is reused and nothing is compiled a second time
(`cargo run -p ulo-bench` would recompile the dependencies). The step costs about half a
minute of run time. It fails when a metric is worse than the baseline in
`crates/ulo-bench/baselines/` by more than that metric's tolerance, or when a benchmark in the
baseline no longer runs.

Hosted runners are shared virtual machines without a real GPU, so tolerances are wide: the
check catches a cost that doubles, not one that grows by a few percent. To refresh a baseline,
copy the report from the step's log (see `crates/ulo-bench/baselines/README.md`).

A hosted machine stalls now and then, which looks like a regression. So when something is worse
than the baseline, the benchmarks run again in a new process, up to three times in all. What is
worse every time is a regression and fails the step; the tolerances are the same as before.

## Soak test

`ulo-bench soak` runs after the benchmarks, from the same program. It opens 24 overlays at once
and waits until each has drawn. Then it opens, changes and closes overlays at random, up to 16 at
a time (8 on macOS), in rounds of a few seconds. After each round everything is closed, and the
backend must hold no capture and no overlay window. What the process holds at that point (memory,
handles, window and drawing objects) is compared between the first and the last third of the run.
The choices come from a fixed number, so a failure repeats.

On pull requests it runs for 40 seconds, enough for a leak of one thing per overlay to show. For
a long run, start the CI workflow by hand on a branch with `soak-seconds`, for example 1800. Do
that before a release and after changes to capture sessions, overlay windows or pools.

## Budgets

`budgets.json` holds what the app may cost the user. Raise a number only on purpose, with the
reason in the pull request.

| Budget | Checked by | Now |
|---|---|---|
| `interfaceKB`: the built interface, uncompressed | Frontend job | 625 KB |
| `installerMB`: what the user downloads | `node scripts/check-budgets.mjs installer <file>` | 3.7 MB on Windows |
| `startSeconds`: from the start of the program to a usable Home screen, debug build on a hosted machine | End-to-end test | see its log |

## End-to-end test

`scripts/e2e-smoke.mjs` starts the real app on the Windows runner and walks the main flow
against the real capture engine, with the app cut off from the network by firewall rules:
step through the introduction, unlock Pro with a license key made for the run
(the debug build reads the public half from `ULO_LICENSE_PUBLIC_KEY`), list the sources,
preview a monitor, create an overlay, freeze and hide it, save it in a layout, remove it and
restore the layout, check that a setting survives a reload, and that the update check says it cannot reach its
server. An AI agent (`scripts/mcp-client.mjs`) then works through the real helper: it opens an
overlay, is refused window titles, is allowed click-through while the window was minimized (the
question comes above everything without becoming the active window), and is locked out at the end.
Then it kills the app with an overlay open and checks that all its processes are gone,
that the next start is within budget and brings the saved layout back, and that a kill while the
layout is being opened leaves it closed the time after. It runs as steps of
the Windows desktop leg, so the app is not compiled a second time, and costs about a minute.

- The script speaks the WebDriver protocol to Microsoft Edge WebDriver directly. On Windows
  the Tauri WebDriver (`tauri-driver`) only forwards to that driver, and leaving it out saves
  compiling it on every run. The test build has the webview's debugging port compiled in
  (`TAURI_CONFIG` from `node scripts/e2e-smoke.mjs --tauri-config`; the
  `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` variable is not applied next to the app's own arguments).
  The script starts the app and the driver attaches to that port. The driver has to match the WebView2 runtime; the script uses the
  runner's own when it does and downloads the matching one otherwise.
- The debug build loads its interface from `localhost:1420`, where the script serves the
  production bundle with the content security policy of the released app, built into `e2e-dist` so that `dist` (and with it the Rust build) is untouched.
- The firewall rules cover the app and its webview, are made only when `CI` is set, and are
  removed at the end. The test build has an update server under `.invalid` and a throwaway
  update key, because a build without them offers no updates.
- Screenshots of the window and of the whole desktop are kept as the `e2e-screenshots`
  artifact of the run, also when the test fails.
- macOS has no WebDriver for its webview. Its flows are covered by the command tests in
  `src-tauri/src/ipc_tests.rs` and the engine tests on the CI Mac.

## Installers

`installers.yml` is a separate workflow because it needs optimized builds, which take much longer
than the debug builds of `ci.yml` and share nothing with them. It has its own build cache.

- On a pull request it runs only when the packaging changes: the Tauri configuration, the
  installer additions in `src-tauri/windows`, the icons, or its own files. **It is not part of
  `CI result`**, so look at it as well before merging such a pull request.
- It has read access only. The installers are files of the run, kept for 30 days.
- `scripts/verify-installer.ps1` works the installed release build through Windows' accessibility
  interface, because a release build has no debugging port. `scripts/verify-installer.sh` checks the
  disk image and the app on macOS. Both keep screenshots as files of the run.
- How it fits into a release is in [RELEASE.md](RELEASE.md).

## Adding to CI

Put a new check into the existing job that already has the right build, instead of adding a
job that repeats setup. Benchmarks and installer builds get their own path filters.

## Rules that keep the cache working

- The `env:` blocks and the `shared-key` of the Rust cache must be identical in `ci.yml` and
  `cache-seed.yml`. The cache key is derived from them, and a mismatch silently means cold builds.
- No job-level variable in `ci.yml` may start with `RUST` or `CARGO` unless `cache-seed.yml`
  has the same one: rust-cache hashes those into its key too.
- Third-party actions are pinned to a full commit, with the version in a comment. Update the
  commit and the comment together.
