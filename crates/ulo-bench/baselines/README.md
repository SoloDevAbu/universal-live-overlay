# Baselines

One file per platform, named after the platform string the harness reports
(`macos-arm64.json`, `windows-x64.json`). A baseline is a report from
`ulo-bench run`, plus a tolerance on every metric.

- Record or refresh one with `cargo run -p ulo-bench -- run --update` on the reference
  machine, which is the GitHub-hosted runner for that system. On a pull request, copy the
  report from the "Benchmark against the baseline" log instead.
- Tolerances and `"optional": true` flags edited by hand survive `--update`.
- A baseline may only get worse together with an explanation in the pull request of what
  costs more and why that is acceptable.
