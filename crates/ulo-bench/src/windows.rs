//! Windows scenarios. Placeholder until the Windows capture track (Phase 1W)
//! replaces this file.

use ulo_bench::report::Report;

pub const PLATFORM: &str = "windows-x64";

pub fn run() -> Result<Report, String> {
    Ok(Report::new(PLATFORM, "none"))
}
