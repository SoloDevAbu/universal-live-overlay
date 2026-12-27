# CI

GitHub Actions on free standard runners (the repository is public). The goal is the fewest
minutes that still run every test that matters.

## Workflows

| Workflow | Runs when | What it does |
|---|---|---|
| `ci.yml` | Pull requests | All validation. |
| `cache-seed.yml` | Push to `main` that changes `Cargo.lock`, a `Cargo.toml` or the toolchain | Compiles dependencies and saves the build cache. No tests, no lints. |
| `audit.yml` | Weekly | Known-vulnerability check of Rust and npm dependencies. |

## How minutes are kept low

- **Nothing is validated twice.** `ci.yml` does not run on `main`. What passed on the pull
  request is not run again after the merge.
- **Jobs run only for what changed.** A change to the frontend does not compile Rust, and a
  documentation-only pull request runs no build at all.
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

## Adding to CI

Put a new check into the existing job that already has the right build, instead of adding a
job that repeats setup. Benchmarks and installer builds get their own path filters.

## Rules that keep the cache working

- The `env:` blocks and the `shared-key` of the Rust cache must be identical in `ci.yml` and
  `cache-seed.yml`. The cache key is derived from them, and a mismatch silently means cold builds.
- Third-party actions are pinned to a full commit, with the version in a comment. Update the
  commit and the comment together.
