//! Command line entry of the benchmark harness.
//!
//! ```text
//! ulo-bench run [--check] [--update] [--out FILE] [--baseline FILE]
//! ulo-bench compare BASELINE REPORT
//! ulo-bench soak [--seconds N]
//! ```
//!
//! `run` performs this platform's scenarios and prints the report as JSON.
//! `--check` then compares it with the committed baseline and exits with a
//! failure on a regression. When something is worse, the whole run is
//! repeated up to twice in a process of its own, because hosted machines
//! stall now and then: a scenario that is worse every time is a regression.
//! `--update` records the run as the new baseline.
//!
//! `soak` opens, changes and closes overlays at random and fails when the
//! process holds more and more (see `ulo_bench::soak`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use ulo_bench::baseline::{Finding, compare, failing_every_time, has_failure, record};
use ulo_bench::report::Report;
use ulo_bench::soak::Outcome;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

/// Linux is a development system only, with no capture or overlay rendering,
/// so there is nothing to measure.
#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use std::time::Duration;

    use ulo_bench::report::Report;
    use ulo_bench::soak::Outcome;

    pub const PLATFORM: &str = "unsupported";

    pub fn run() -> Result<Report, String> {
        Ok(Report::new(PLATFORM, "none"))
    }

    pub fn soak(_time: Duration) -> Result<Outcome, String> {
        Err("there is no capture on this system to soak".to_owned())
    }
}

#[derive(Debug, Default)]
struct RunArgs {
    check: bool,
    update: bool,
    out: Option<PathBuf>,
    baseline: Option<PathBuf>,
}

const USAGE: &str = "usage: ulo-bench run [--check] [--update] [--out FILE] [--baseline FILE]\n       ulo-bench compare BASELINE REPORT\n       ulo-bench soak [--seconds N]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((command, rest)) if command == "run" => parse_run_args(rest).and_then(|a| run(&a)),
        Some((command, [baseline, report])) if command == "compare" => {
            read_report(Path::new(baseline))
                .and_then(|b| Ok((b, read_report(Path::new(report))?)))
                .map(|(b, r)| check(&b, &r))
        }
        Some((command, [])) if command == "soak" => soak(SOAK_TIME),
        Some((command, [option, seconds])) if command == "soak" && option == "--seconds" => seconds
            .parse()
            .map_err(|_| USAGE.to_owned())
            .and_then(|seconds| soak(Duration::from_secs(seconds))),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

/// Long enough for a leak of one thing per overlay to stand out.
const SOAK_TIME: Duration = Duration::from_secs(40);

/// Returns whether nothing grew and nothing failed.
fn soak(time: Duration) -> Result<bool, String> {
    let Outcome {
        rounds,
        overlays_opened,
        changes,
        slowest_call,
        gauges,
        problems,
    } = platform::soak(time)?;
    eprintln!(
        "{rounds} rounds, {overlays_opened} overlays opened, {changes} changes, \
         slowest engine call {} ms",
        slowest_call.as_millis()
    );
    for (name, start, end, may_grow) in gauges {
        eprintln!("{name}: {start:.1} at the start, {end:.1} at the end (may grow by {may_grow})");
    }
    for problem in &problems {
        eprintln!("PROBLEM  {problem}");
    }
    let passed = problems.is_empty();
    eprintln!("soak test {}", if passed { "passed" } else { "FAILED" });
    Ok(passed)
}

fn parse_run_args(args: &[String]) -> Result<RunArgs, String> {
    let mut parsed = RunArgs::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let mut path = |name: &str| {
            iter.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{name} needs a file path\n{USAGE}"))
        };
        match arg.as_str() {
            "--check" => parsed.check = true,
            "--update" => parsed.update = true,
            "--out" => parsed.out = Some(path("--out")?),
            "--baseline" => parsed.baseline = Some(path("--baseline")?),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(parsed)
}

fn default_baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("baselines")
        .join(format!("{}.json", platform::PLATFORM))
}

/// Returns whether the run passed.
fn run(args: &RunArgs) -> Result<bool, String> {
    let report = platform::run()?;
    let json = to_json(&report)?;
    println!("{json}");
    if let Some(out) = &args.out {
        write(out, &json)?;
    }

    let baseline_path = args.baseline.clone().unwrap_or_else(default_baseline_path);
    let baseline = if baseline_path.exists() {
        Some(read_report(&baseline_path)?)
    } else {
        None
    };

    if args.update {
        let next = record(baseline.as_ref(), &report).map_err(|missing| {
            format!(
                "not recorded: this run lacks what the current baseline requires ({}). \
                 Remove it from {} by hand if it is retired on purpose.",
                missing.join(", "),
                baseline_path.display()
            )
        })?;
        write(&baseline_path, &to_json(&next)?)?;
        eprintln!("baseline written to {}", baseline_path.display());
        return Ok(true);
    }
    if !args.check {
        return Ok(true);
    }
    match baseline {
        Some(baseline) => check_repeatedly(&baseline, &report),
        // A platform with no scenarios yet has nothing to protect.
        None if report.scenarios.is_empty() => {
            eprintln!("no scenarios and no baseline for {}", platform::PLATFORM);
            Ok(true)
        }
        None => Err(format!(
            "no baseline at {}: record one with `ulo-bench run --update` on the reference machine",
            baseline_path.display()
        )),
    }
}

/// Runs made in all before something that got worse counts as a regression.
const ATTEMPTS: usize = 3;

/// Checks `report`, and while a scenario has failed in every run so far,
/// runs the benchmarks again.
fn check_repeatedly(baseline: &Report, report: &Report) -> Result<bool, String> {
    let mut runs = vec![findings(baseline, report)];
    while !failing_every_time(&runs).is_empty() && runs.len() < ATTEMPTS {
        eprintln!(
            "worse than the baseline: measuring again (run {} of {ATTEMPTS})",
            runs.len() + 1
        );
        runs.push(findings(baseline, &run_in_new_process()?));
    }
    let still = failing_every_time(&runs);
    if !still.is_empty() {
        eprintln!("worse in each of {} runs:", runs.len());
        for finding in &still {
            eprintln!("{finding}");
        }
    }
    Ok(verdict(!still.is_empty()))
}

/// A fresh process, so that memory the first run left behind is not counted
/// against the next.
fn run_in_new_process() -> Result<Report, String> {
    let program = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let out = std::env::temp_dir().join(format!("ulo-bench-{}.json", std::process::id()));
    let status = std::process::Command::new(program)
        .arg("run")
        .arg("--out")
        .arg(&out)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("cannot run the benchmarks again: {e}"))?;
    if !status.success() {
        return Err(format!("running the benchmarks again failed: {status}"));
    }
    let report = read_report(&out);
    let _ = std::fs::remove_file(&out);
    report
}

fn findings(baseline: &Report, report: &Report) -> Vec<Finding> {
    let findings = compare(baseline, report);
    for finding in &findings {
        eprintln!("{finding}");
    }
    for note in &report.notes {
        eprintln!("note  {note}");
    }
    findings
}

fn check(baseline: &Report, report: &Report) -> bool {
    verdict(has_failure(&findings(baseline, report)))
}

fn verdict(failed: bool) -> bool {
    eprintln!(
        "{}",
        if failed {
            "benchmark check FAILED"
        } else {
            "benchmark check passed"
        }
    );
    !failed
}

fn to_json(report: &Report) -> Result<String, String> {
    serde_json::to_string_pretty(report).map_err(|e| format!("cannot serialize the report: {e}"))
}

fn read_report(path: &Path) -> Result<Report, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))
}

fn write(path: &Path, json: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, format!("{json}\n"))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}
