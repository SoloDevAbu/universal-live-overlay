//! Command line entry of the benchmark harness.
//!
//! ```text
//! ulo-bench run [--check] [--update] [--out FILE] [--baseline FILE]
//! ulo-bench compare BASELINE REPORT
//! ```
//!
//! `run` performs this platform's scenarios and prints the report as JSON.
//! `--check` then compares it with the committed baseline and exits with a
//! failure on a regression. `--update` records the run as the new baseline.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ulo_bench::baseline::{compare, has_failure, record};
use ulo_bench::report::Report;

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
    use ulo_bench::report::Report;

    pub const PLATFORM: &str = "unsupported";

    pub fn run() -> Result<Report, String> {
        Ok(Report::new(PLATFORM, "none"))
    }
}

#[derive(Debug, Default)]
struct RunArgs {
    check: bool,
    update: bool,
    out: Option<PathBuf>,
    baseline: Option<PathBuf>,
}

const USAGE: &str = "usage: ulo-bench run [--check] [--update] [--out FILE] [--baseline FILE]\n       ulo-bench compare BASELINE REPORT";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((command, rest)) if command == "run" => parse_run_args(rest).and_then(|a| run(&a)),
        Some((command, [baseline, report])) if command == "compare" => {
            read_report(Path::new(baseline))
                .and_then(|b| Ok((b, read_report(Path::new(report))?)))
                .map(|(b, r)| check(&b, &r))
        }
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
        Some(baseline) => Ok(check(&baseline, &report)),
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

fn check(baseline: &Report, report: &Report) -> bool {
    let findings = compare(baseline, report);
    for finding in &findings {
        eprintln!("{finding}");
    }
    for note in &report.notes {
        eprintln!("note  {note}");
    }
    let failed = has_failure(&findings);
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
