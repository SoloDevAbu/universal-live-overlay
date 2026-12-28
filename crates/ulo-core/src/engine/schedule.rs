//! When to look for lost sources: soon after something happened, then less
//! and less often, and never when there is nothing to look for.

use std::time::Duration;

/// How long to wait after a reason to look. The system reports one change of
/// the monitors in several steps, and a window that was just opened needs a
/// moment to get its title.
const SETTLE: Duration = Duration::from_millis(700);

/// The longest a row of new reasons can put off the first look.
const SETTLE_LIMIT: Duration = Duration::from_secs(3);

/// Until when, after the last reason, to look how often. The last entry holds
/// for good.
const PACE: [(Duration, Duration); 3] = [
    (Duration::from_secs(60), Duration::from_secs(2)),
    (Duration::from_secs(600), Duration::from_secs(10)),
    (Duration::MAX, Duration::from_secs(30)),
];

/// Says when to call [`crate::engine::Engine::recover`]. It holds no clock:
/// every time is given by the caller, counted from any fixed moment.
#[derive(Debug, Clone, Default)]
pub struct RecoverySchedule {
    current: Option<Plan>,
}

#[derive(Debug, Clone)]
struct Plan {
    /// What [`crate::engine::Engine::recovery_wanted`] said.
    reason: u64,
    /// When the last reason came up.
    since: Duration,
    next: Duration,
    /// The latest moment for the first look. `None` once it has happened.
    first_until: Option<Duration>,
}

impl RecoverySchedule {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes in what [`crate::engine::Engine::recovery_wanted`] says now.
    /// To be called after anything that may have changed it.
    pub fn update(&mut self, wanted: Option<u64>, now: Duration) {
        let Some(reason) = wanted else {
            self.current = None;
            return;
        };
        if let Some(plan) = &self.current
            && plan.reason == reason
        {
            return;
        }
        let first_until = self
            .current
            .as_ref()
            .and_then(|plan| plan.first_until)
            .unwrap_or(now + SETTLE_LIMIT);
        self.current = Some(Plan {
            reason,
            since: now,
            next: (now + SETTLE).min(first_until),
            first_until: Some(first_until),
        });
    }

    /// How long until the next look, or `None` when none is planned.
    pub fn wait(&self, now: Duration) -> Option<Duration> {
        self.current
            .as_ref()
            .map(|plan| plan.next.saturating_sub(now))
    }

    /// To be called when a look took place.
    pub fn looked(&mut self, now: Duration) {
        if let Some(plan) = &mut self.current {
            let age = now.saturating_sub(plan.since);
            let pace = PACE
                .iter()
                .find(|(until, _)| age < *until)
                .map_or(PACE[PACE.len() - 1].1, |(_, every)| *every);
            plan.next = now + pace;
            plan.first_until = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// The moments of the looks until `end` with nothing else happening.
    fn looks(schedule: &mut RecoverySchedule, mut now: Duration, end: Duration) -> Vec<Duration> {
        let mut looks = Vec::new();
        while let Some(wait) = schedule.wait(now) {
            now += wait;
            if now >= end {
                break;
            }
            looks.push(now);
            schedule.looked(now);
        }
        looks
    }

    #[test]
    fn nothing_lost_means_no_timer() {
        let mut schedule = RecoverySchedule::new();
        assert_eq!(schedule.wait(ms(0)), None);
        schedule.update(Some(1), ms(0));
        assert!(schedule.wait(ms(0)).is_some());
        schedule.update(None, ms(100));
        assert_eq!(schedule.wait(ms(100)), None);
        schedule.looked(ms(200));
        assert_eq!(schedule.wait(ms(200)), None);
    }

    #[test]
    fn it_looks_soon_then_less_often() {
        let mut schedule = RecoverySchedule::new();
        schedule.update(Some(1), ms(1_000));
        let hour = Duration::from_secs(3_600);
        let looks = looks(&mut schedule, ms(1_000), hour);
        assert_eq!(looks[0], ms(1_700));
        assert_eq!(looks[1], ms(3_700));
        let within = |from: u64, to: u64| {
            looks
                .iter()
                .filter(|at| (from..to).contains(&at.as_secs()))
                .count()
        };
        assert!((29..=31).contains(&within(0, 61)));
        assert!((53..=55).contains(&within(61, 601)));
        assert!((99..=101).contains(&within(601, 3_600)));
    }

    #[test]
    fn the_same_reason_does_not_start_it_over() {
        let mut schedule = RecoverySchedule::new();
        schedule.update(Some(1), ms(0));
        schedule.looked(ms(700));
        schedule.update(Some(1), ms(1_000));
        assert_eq!(schedule.wait(ms(1_000)), Some(ms(1_700)));
        // A new one does.
        schedule.update(Some(2), ms(1_000));
        assert_eq!(schedule.wait(ms(1_000)), Some(SETTLE));
    }

    #[test]
    fn a_row_of_changes_is_waited_out_but_not_forever() {
        let mut schedule = RecoverySchedule::new();
        let mut now = ms(0);
        for reason in 0..5 {
            schedule.update(Some(reason), now);
            assert_eq!(schedule.wait(now), Some(SETTLE));
            now += ms(500);
        }
        for reason in 5..20 {
            schedule.update(Some(reason), now);
            now += ms(500);
        }
        assert_eq!(schedule.wait(now), Some(ms(0)), "the look is overdue");
    }
}
