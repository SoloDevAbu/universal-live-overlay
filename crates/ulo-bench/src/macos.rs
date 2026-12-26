//! macOS scenarios. Filled in by the macOS capture track (Phase 1M).

use ulo_bench::report::Report;

pub const PLATFORM: &str = "macos-arm64";

pub fn run() -> Result<Report, String> {
    Ok(Report::new(PLATFORM, "none"))
}
