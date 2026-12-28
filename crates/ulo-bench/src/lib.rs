//! Benchmark and regression harness.
//!
//! The platform-neutral parts live here: the report format, the metric
//! catalogue with its tolerances, the baseline comparison, timing statistics
//! and process sampling. The scenarios themselves are run by `macos.rs` and
//! `windows.rs` in the binary, on top of the platform crates.
//!
//! Numbers from hosted CI runners exist to catch regressions. They say nothing
//! about real hardware and must not be used as product claims.

pub mod baseline;
pub mod metrics;
pub mod process;
pub mod report;
pub mod soak;
pub mod stats;

pub use baseline::{Finding, Outcome, compare};
pub use metrics::{Direction, MetricSpec, Tolerance, Unit};
pub use process::ProcessSample;
pub use report::{Metric, Report, ScenarioResult, SourceKind};
pub use stats::Samples;
