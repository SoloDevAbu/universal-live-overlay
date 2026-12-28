//! Compares a fresh report with the committed baseline, and records baselines.

use std::fmt;

use crate::metrics::{Tolerance, default_tolerance};
use crate::report::{Report, SCHEMA_VERSION};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    /// Worth reading, does not fail the check.
    Note,
    Fail,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub outcome: Outcome,
    pub scenario: String,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = match self.outcome {
            Outcome::Pass => "ok  ",
            Outcome::Note => "note",
            Outcome::Fail => "FAIL",
        };
        write!(f, "{tag}  {:<28} {}", self.scenario, self.message)
    }
}

pub fn has_failure(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.outcome == Outcome::Fail)
}

/// The failures that every one of several runs has: the scenarios that never
/// passed as a whole, with what the last run found.
///
/// A hosted machine stalls now and then for longer than a scenario lasts,
/// and then a single run says nothing about the code. Code that has become
/// slower is slower in every run. A scenario passes only when all of its
/// metrics are within their limits in the same run.
pub fn failing_every_time(runs: &[Vec<Finding>]) -> Vec<&Finding> {
    let Some((last, earlier)) = runs.split_last() else {
        return Vec::new();
    };
    let fails_in = |run: &[Finding], scenario: &str| {
        run.iter()
            .any(|f| f.outcome == Outcome::Fail && f.scenario == scenario)
    };
    last.iter()
        .filter(|f| f.outcome == Outcome::Fail)
        .filter(|f| earlier.iter().all(|run| fails_in(run, &f.scenario)))
        .collect()
}

/// Checks `current` against `baseline`.
///
/// Fails when a metric moved past its tolerance in the bad direction, and
/// also when something the baseline measures is missing from the run: a
/// benchmark must not be able to pass by no longer running. A scenario the
/// baseline marks optional may be missing.
pub fn compare(baseline: &Report, current: &Report) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut push = |outcome, scenario: &str, message: String| {
        findings.push(Finding {
            outcome,
            scenario: scenario.to_owned(),
            message,
        });
    };

    let mut mismatch = baseline.schema != SCHEMA_VERSION;
    for (what, old, new) in [
        (
            "schema",
            baseline.schema.to_string(),
            current.schema.to_string(),
        ),
        (
            "platform",
            baseline.platform.clone(),
            current.platform.clone(),
        ),
        ("profile", baseline.profile.clone(), current.profile.clone()),
    ] {
        if old != new {
            mismatch = true;
            push(
                Outcome::Fail,
                "-",
                format!("baseline {what} is {old}, this run is {new}: record a new baseline"),
            );
        }
    }
    if mismatch {
        if findings.is_empty() {
            findings.push(Finding {
                outcome: Outcome::Fail,
                scenario: "-".to_owned(),
                message: format!(
                    "baseline schema {} is not the supported schema {SCHEMA_VERSION}",
                    baseline.schema
                ),
            });
        }
        return findings;
    }
    if baseline.renderer != current.renderer {
        push(
            Outcome::Note,
            "-",
            format!(
                "renderer differs from the baseline ({} then, {} now)",
                baseline.renderer, current.renderer
            ),
        );
    }

    for expected in &baseline.scenarios {
        let Some(actual) = current.scenario(&expected.name) else {
            let (outcome, message) = if expected.optional {
                (
                    Outcome::Note,
                    "optional scenario did not run on this machine",
                )
            } else {
                (Outcome::Fail, "scenario is in the baseline but did not run")
            };
            push(outcome, &expected.name, message.to_owned());
            continue;
        };
        if actual.source != expected.source {
            push(
                Outcome::Fail,
                &expected.name,
                format!(
                    "frame source changed from {:?} to {:?}",
                    expected.source, actual.source
                ),
            );
            continue;
        }
        for (name, base) in &expected.metrics {
            let Some(now) = actual.metrics.get(name) else {
                push(
                    Outcome::Fail,
                    &expected.name,
                    format!("{name}: in the baseline but not measured"),
                );
                continue;
            };
            let tolerance = base.tolerance.unwrap_or_else(|| default_tolerance(name));
            let limit = tolerance.limit(base.direction, base.value);
            let outcome = if tolerance.is_regression(base.direction, base.value, now.value) {
                Outcome::Fail
            } else {
                Outcome::Pass
            };
            push(
                outcome,
                &expected.name,
                format!(
                    "{name}: {} (baseline {}, limit {limit:.3})",
                    now.value, base.value
                ),
            );
        }
        for name in actual.metrics.keys() {
            if !expected.metrics.contains_key(name) {
                push(
                    Outcome::Note,
                    &expected.name,
                    format!("{name}: measured but not in the baseline, so not checked"),
                );
            }
        }
    }
    for actual in &current.scenarios {
        if baseline.scenario(&actual.name).is_none() {
            push(
                Outcome::Note,
                &actual.name,
                "scenario is not in the baseline, so not checked".to_owned(),
            );
        }
    }
    findings
}

/// Turns a fresh report into a baseline. Tolerances, `optional` flags and
/// `baseline_notes` written by hand in the previous baseline are kept, and an
/// optional scenario this machine could not run is carried over unchanged.
///
/// Fails when the run lacks a scenario or metric the previous baseline
/// requires. Recording would otherwise drop it silently, and the check would
/// pass from then on without it. To retire a benchmark on purpose, remove it
/// from the baseline file by hand first.
pub fn record(previous: Option<&Report>, current: &Report) -> Result<Report, Vec<String>> {
    let mut missing = Vec::new();
    for old in previous.map_or(&[][..], |p| &p.scenarios) {
        if old.optional {
            continue;
        }
        match current.scenario(&old.name) {
            None => missing.push(format!("scenario {}", old.name)),
            Some(new) => missing.extend(
                old.metrics
                    .keys()
                    .filter(|name| !new.metrics.contains_key(*name))
                    .map(|name| format!("metric {name} of scenario {}", old.name)),
            ),
        }
    }
    if !missing.is_empty() {
        return Err(missing);
    }

    let mut next = current.clone();
    for scenario in &mut next.scenarios {
        let old = previous.and_then(|p| p.scenario(&scenario.name));
        scenario.optional = old.is_some_and(|o| o.optional);
        for (name, metric) in &mut scenario.metrics {
            let kept: Option<Tolerance> = old
                .and_then(|o| o.metrics.get(name))
                .and_then(|m| m.tolerance);
            metric.tolerance = Some(kept.unwrap_or_else(|| default_tolerance(name)));
        }
    }
    if let Some(previous) = previous {
        next.baseline_notes.clone_from(&previous.baseline_notes);
        for old in &previous.scenarios {
            if old.optional && next.scenario(&old.name).is_none() {
                next.scenarios.push(old.clone());
            }
        }
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{CPU_PERCENT, FPS, GPU_MEMORY_MB};
    use crate::report::{ScenarioResult, SourceKind};

    fn report(fps: f64, cpu: f64) -> Report {
        let mut report = Report::new("test-os", "test-gpu");
        let mut scenario = ScenarioResult::new("synthetic_60", SourceKind::Synthetic);
        scenario.set(&FPS, fps);
        scenario.set(&CPU_PERCENT, cpu);
        report.scenarios.push(scenario);
        report
    }

    fn baseline(fps: f64, cpu: f64) -> Report {
        record(None, &report(fps, cpu)).expect("nothing can be missing without a previous baseline")
    }

    #[test]
    fn identical_run_passes() {
        let findings = compare(&baseline(60.0, 10.0), &report(60.0, 10.0));
        assert!(!has_failure(&findings), "{findings:?}");
        assert_eq!(findings.len(), 2);
    }

    #[test]
    fn improvement_passes() {
        assert!(!has_failure(&compare(
            &baseline(60.0, 10.0),
            &report(90.0, 1.0)
        )));
    }

    #[test]
    fn frame_rate_drop_fails() {
        let findings = compare(&baseline(60.0, 10.0), &report(30.0, 10.0));
        let failed: Vec<_> = findings
            .iter()
            .filter(|f| f.outcome == Outcome::Fail)
            .collect();
        assert_eq!(failed.len(), 1);
        assert!(failed[0].message.starts_with("fps:"));
    }

    #[test]
    fn cpu_increase_fails() {
        assert!(has_failure(&compare(
            &baseline(60.0, 10.0),
            &report(60.0, 40.0)
        )));
    }

    #[test]
    fn only_a_scenario_that_never_passes_is_a_regression() {
        let base = baseline(60.0, 10.0);
        let good = compare(&base, &report(60.0, 10.0));
        let slow = compare(&base, &report(20.0, 10.0));
        let hot = compare(&base, &report(60.0, 90.0));
        assert!(failing_every_time(&[slow.clone(), good]).is_empty());
        // Other metrics each time, but never a run in which all are good.
        let failing = [slow.clone(), hot];
        let still = failing_every_time(&failing);
        assert_eq!(still.len(), 1);
        assert!(still[0].message.starts_with("cpu_percent:"));
        assert_eq!(failing_every_time(&[slow]).len(), 1);
    }

    #[test]
    fn a_missing_scenario_fails_however_often_it_is_run() {
        let mut empty = report(60.0, 10.0);
        empty.scenarios.clear();
        let base = baseline(60.0, 10.0);
        let run = compare(&base, &empty);
        assert_eq!(failing_every_time(&[run.clone(), run]).len(), 1);
    }

    #[test]
    fn tolerance_stored_in_the_baseline_wins_over_the_default() {
        let mut strict = baseline(60.0, 10.0);
        let fps = strict.scenarios[0].metrics.get_mut(FPS.name).expect("fps");
        fps.tolerance = Some(Tolerance {
            relative: 0.0,
            absolute: 0.5,
        });
        assert!(has_failure(&compare(&strict, &report(59.0, 10.0))));
        assert!(!has_failure(&compare(
            &baseline(60.0, 10.0),
            &report(59.0, 10.0)
        )));
    }

    #[test]
    fn a_missing_scenario_fails_unless_optional() {
        let mut empty = report(60.0, 10.0);
        empty.scenarios.clear();
        let mut base = baseline(60.0, 10.0);
        assert!(has_failure(&compare(&base, &empty)));
        base.scenarios[0].optional = true;
        assert!(!has_failure(&compare(&base, &empty)));
    }

    #[test]
    fn a_missing_metric_fails() {
        let mut current = report(60.0, 10.0);
        current.scenarios[0].metrics.remove(CPU_PERCENT.name);
        assert!(has_failure(&compare(&baseline(60.0, 10.0), &current)));
    }

    #[test]
    fn extra_metrics_and_scenarios_are_noted_not_failed() {
        let mut current = report(60.0, 10.0);
        current.scenarios[0].set(&GPU_MEMORY_MB, 12.0);
        current
            .scenarios
            .push(ScenarioResult::new("display_60", SourceKind::Display));
        let findings = compare(&baseline(60.0, 10.0), &current);
        assert!(!has_failure(&findings));
        assert_eq!(
            findings
                .iter()
                .filter(|f| f.outcome == Outcome::Note)
                .count(),
            2
        );
    }

    #[test]
    fn a_changed_frame_source_fails() {
        let mut current = report(60.0, 10.0);
        current.scenarios[0].source = SourceKind::Display;
        assert!(has_failure(&compare(&baseline(60.0, 10.0), &current)));
    }

    #[test]
    fn platform_or_profile_mismatch_fails() {
        let mut current = report(60.0, 10.0);
        current.platform = "other-os".into();
        assert!(has_failure(&compare(&baseline(60.0, 10.0), &current)));
        let mut current = report(60.0, 10.0);
        current.profile = "other".into();
        assert!(has_failure(&compare(&baseline(60.0, 10.0), &current)));
    }

    #[test]
    fn recording_keeps_tuned_tolerances_and_optional_scenarios() {
        let mut old = baseline(60.0, 10.0);
        let tuned = Tolerance {
            relative: 0.01,
            absolute: 0.0,
        };
        old.scenarios[0]
            .metrics
            .get_mut(FPS.name)
            .expect("fps")
            .tolerance = Some(tuned);
        let mut optional = ScenarioResult::new("display_60", SourceKind::Display);
        optional.optional = true;
        old.scenarios.push(optional);

        old.baseline_notes
            .push("fps tolerance tuned by hand".to_owned());

        let next = record(Some(&old), &report(58.0, 11.0)).expect("nothing is missing");
        assert_eq!(next.baseline_notes, old.baseline_notes);
        let fps = next.scenarios[0].metrics[FPS.name];
        assert_eq!(fps.value, 58.0);
        assert_eq!(fps.tolerance, Some(tuned));
        assert_eq!(
            next.scenarios[0].metrics[CPU_PERCENT.name].tolerance,
            Some(CPU_PERCENT.tolerance)
        );
        assert!(next.scenario("display_60").is_some_and(|s| s.optional));
    }

    #[test]
    fn recording_refuses_to_drop_a_required_scenario_or_metric() {
        let old = baseline(60.0, 10.0);

        let mut without_metric = report(60.0, 10.0);
        without_metric.scenarios[0].metrics.remove(CPU_PERCENT.name);
        let missing = record(Some(&old), &without_metric).expect_err("a metric is missing");
        assert_eq!(missing, ["metric cpu_percent of scenario synthetic_60"]);

        let mut without_scenario = report(60.0, 10.0);
        without_scenario.scenarios.clear();
        let missing = record(Some(&old), &without_scenario).expect_err("a scenario is missing");
        assert_eq!(missing, ["scenario synthetic_60"]);
    }

    #[test]
    fn a_baseline_round_trips_through_json() {
        let base = baseline(60.0, 10.0);
        let text = serde_json::to_string_pretty(&base).expect("serializes");
        let back: Report = serde_json::from_str(&text).expect("parses");
        assert_eq!(back, base);
    }
}
