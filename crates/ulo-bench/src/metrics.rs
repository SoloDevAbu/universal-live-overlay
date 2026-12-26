//! The catalogue of common metrics and how much each may move before the
//! regression check fails.
//!
//! The tolerances here are defaults. They are copied into a baseline when it
//! is recorded, and the baseline's copy is what the check uses, so a platform
//! can tune a metric without changing another platform's check.
//!
//! Defaults are wide because hosted runners are shared, virtualised and have
//! no real GPU. They are meant to catch a change that doubles a cost or halves
//! the frame rate, not a few percent. Tighten them with evidence from repeated
//! runs, and never loosen one to make a pull request pass.

use serde::{Deserialize, Serialize};

/// Which way is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    HigherIsBetter,
    LowerIsBetter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    FramesPerSecond,
    Milliseconds,
    Percent,
    Megabytes,
    Count,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tolerance {
    /// Allowed change as a fraction of the baseline value.
    pub relative: f64,
    /// Allowed change in the metric's own unit, added to the relative part.
    /// Keeps tiny baselines (0.2 % CPU) from failing on noise.
    pub absolute: f64,
}

impl Tolerance {
    /// Used for a metric that is in no catalogue and has no tolerance yet.
    pub const FALLBACK: Tolerance = Tolerance {
        relative: 0.5,
        absolute: 0.0,
    };

    /// The worst value that still passes for this baseline.
    pub fn limit(&self, direction: Direction, baseline: f64) -> f64 {
        let margin = baseline.abs() * self.relative + self.absolute;
        match direction {
            Direction::HigherIsBetter => baseline - margin,
            Direction::LowerIsBetter => baseline + margin,
        }
    }

    pub fn is_regression(&self, direction: Direction, baseline: f64, current: f64) -> bool {
        if !current.is_finite() {
            return true;
        }
        match direction {
            Direction::HigherIsBetter => current < self.limit(direction, baseline),
            Direction::LowerIsBetter => current > self.limit(direction, baseline),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricSpec {
    pub name: &'static str,
    pub unit: Unit,
    pub direction: Direction,
    pub tolerance: Tolerance,
}

const fn lower(name: &'static str, unit: Unit, relative: f64, absolute: f64) -> MetricSpec {
    MetricSpec {
        name,
        unit,
        direction: Direction::LowerIsBetter,
        tolerance: Tolerance { relative, absolute },
    }
}

/// Frames presented per second, averaged over the scenario.
pub const FPS: MetricSpec = MetricSpec {
    name: "fps",
    unit: Unit::FramesPerSecond,
    direction: Direction::HigherIsBetter,
    tolerance: Tolerance {
        relative: 0.15,
        absolute: 1.0,
    },
};
/// 95th percentile of the time between two presented frames.
pub const FRAME_INTERVAL_P95_MS: MetricSpec =
    lower("frame_interval_p95_ms", Unit::Milliseconds, 0.5, 5.0);
/// Median time from a frame arriving from the source to the GPU finishing it.
pub const LATENCY_P50_MS: MetricSpec = lower("latency_p50_ms", Unit::Milliseconds, 0.5, 3.0);
pub const LATENCY_P95_MS: MetricSpec = lower("latency_p95_ms", Unit::Milliseconds, 1.0, 10.0);
/// Share of source frames that never reached the screen.
pub const DROPPED_PERCENT: MetricSpec = lower("dropped_percent", Unit::Percent, 0.0, 5.0);
/// Process CPU time over wall time, in percent of one core.
pub const CPU_PERCENT: MetricSpec = lower("cpu_percent", Unit::Percent, 0.5, 5.0);
/// Process memory at the end of the scenario.
pub const MEMORY_MB: MetricSpec = lower("memory_mb", Unit::Megabytes, 0.25, 20.0);
/// GPU memory allocated by the process at the end of the scenario.
pub const GPU_MEMORY_MB: MetricSpec = lower("gpu_memory_mb", Unit::Megabytes, 0.25, 8.0);
/// Process memory growth across a create-and-destroy loop.
pub const MEMORY_GROWTH_MB: MetricSpec = lower("memory_growth_mb", Unit::Megabytes, 0.0, 8.0);
/// GPU memory growth across a create-and-destroy loop.
pub const GPU_MEMORY_GROWTH_MB: MetricSpec =
    lower("gpu_memory_growth_mb", Unit::Megabytes, 0.0, 2.0);

pub const CATALOGUE: &[MetricSpec] = &[
    FPS,
    FRAME_INTERVAL_P95_MS,
    LATENCY_P50_MS,
    LATENCY_P95_MS,
    DROPPED_PERCENT,
    CPU_PERCENT,
    MEMORY_MB,
    GPU_MEMORY_MB,
    MEMORY_GROWTH_MB,
    GPU_MEMORY_GROWTH_MB,
];

pub fn default_tolerance(name: &str) -> Tolerance {
    CATALOGUE
        .iter()
        .find(|m| m.name == name)
        .map_or(Tolerance::FALLBACK, |m| m.tolerance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_names_are_unique() {
        for (i, a) in CATALOGUE.iter().enumerate() {
            assert!(
                CATALOGUE[i + 1..].iter().all(|b| b.name != a.name),
                "{}",
                a.name
            );
        }
    }

    #[test]
    fn higher_is_better_fails_only_below_the_limit() {
        // Baseline 60: limit is 60 - (9 + 1) = 50.
        let (t, d) = (FPS.tolerance, FPS.direction);
        assert!(!t.is_regression(d, 60.0, 75.0));
        assert!(!t.is_regression(d, 60.0, 50.0));
        assert!(t.is_regression(d, 60.0, 49.9));
    }

    #[test]
    fn lower_is_better_fails_only_above_the_limit() {
        // Baseline 10: limit is 10 + (5 + 5) = 20.
        let (t, d) = (CPU_PERCENT.tolerance, CPU_PERCENT.direction);
        assert!(!t.is_regression(d, 10.0, 0.0));
        assert!(!t.is_regression(d, 10.0, 20.0));
        assert!(t.is_regression(d, 10.0, 20.1));
    }

    #[test]
    fn absolute_slack_protects_tiny_baselines() {
        let (t, d) = (CPU_PERCENT.tolerance, CPU_PERCENT.direction);
        assert!(!t.is_regression(d, 0.1, 3.0));
    }

    #[test]
    fn a_value_that_is_not_a_number_is_a_regression() {
        let (t, d) = (CPU_PERCENT.tolerance, CPU_PERCENT.direction);
        assert!(t.is_regression(d, 10.0, f64::NAN));
        assert!(t.is_regression(d, 10.0, f64::INFINITY));
    }
}
