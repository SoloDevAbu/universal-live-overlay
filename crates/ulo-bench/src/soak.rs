//! The soak test: many overlays are opened, changed and closed at random for
//! as long as asked, through the engine as the app uses it. Everything is
//! closed after each round, and what the process holds then must not grow
//! from round to round.
//!
//! This is the platform-neutral part. `macos.rs` and `windows.rs` in the
//! binary provide the [`Stage`] it runs on.

use std::time::{Duration, Instant};

use ulo_core::engine::{
    BackendEvent, CaptureBackend, CaptureTarget, Color, CreateOverlay, Engine, EngineError,
    OverlayId, OverlayPatch, OverlayStyle,
};
use ulo_core::view::{ContentFit, ViewSpec};
use ulo_core::{Rect, RefreshRate, Size};

/// Something the process holds, read while no overlay is open.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gauge {
    pub name: &'static str,
    pub value: f64,
    /// How much more it may be at the end than at the start before it counts
    /// as a leak: what the system does on its own account.
    pub may_grow: f64,
}

/// What the backend itself says it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Held {
    pub sessions: usize,
    pub surfaces: usize,
}

/// The machine the soak test runs on.
pub trait Stage {
    type Backend: CaptureBackend;

    /// Opens what is captured in this round and names it with its size.
    fn open_sources(
        &mut self,
        engine: &mut Engine<Self::Backend>,
    ) -> Result<Vec<(CaptureTarget, Size)>, String>;
    /// Takes away what can be taken away, with overlays still showing it.
    fn close_sources(&mut self);
    /// Calls the engine from where the app does.
    fn call<R: Send>(
        &mut self,
        engine: &mut Engine<Self::Backend>,
        work: impl FnOnce(&mut Engine<Self::Backend>) -> R + Send,
    ) -> Result<R, String>;
    /// Lets the overlays draw for a while.
    fn rest(&mut self, time: Duration);
    /// What the backend reported since the last call.
    fn events(&mut self) -> Vec<BackendEvent>;
    /// Overlays of `engine` that have shown something so far.
    fn drawn(&mut self, engine: &Engine<Self::Backend>) -> usize;
    fn held(&mut self, engine: &Engine<Self::Backend>) -> Held;
    fn gauges(&mut self, engine: &Engine<Self::Backend>) -> Result<Vec<Gauge>, String>;
}

#[derive(Debug, Clone, Copy)]
pub struct Plan {
    /// How long the rounds take together.
    pub time: Duration,
    /// How long overlays are changed before everything is closed.
    pub round: Duration,
    /// How long the system gets to release things before they are counted.
    pub settle: Duration,
    /// Overlays open at once while things change.
    pub overlays: usize,
    /// Overlays opened at once at the start, to see that all of them draw.
    pub crowd: usize,
    pub seed: u64,
}

impl Plan {
    pub fn lasting(time: Duration) -> Self {
        Self {
            time,
            round: Duration::from_millis(2500),
            settle: Duration::from_millis(400),
            overlays: 16,
            crowd: 24,
            seed: 12,
        }
    }
}

/// Rounds at the start that are not judged: pools and caches fill up.
const WARM_UP_ROUNDS: usize = 2;
/// Judged rounds a run needs for its first and last third to say anything.
const FEWEST_ROUNDS: usize = 6;
/// An engine call that takes longer than this has hung: it is what the
/// platforms give the main thread before they give up on it.
const SLOWEST_CALL: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub struct Outcome {
    pub rounds: usize,
    pub overlays_opened: u64,
    pub changes: u64,
    pub slowest_call: Duration,
    /// Each gauge with its value at the start, at the end and the most it
    /// was allowed to grow.
    pub gauges: Vec<(&'static str, f64, f64, f64)>,
    /// What went wrong. Empty when the app would run on like this for ever.
    pub problems: Vec<String>,
}

/// Runs the test. An `Err` means that it could not be carried out.
pub fn run<S: Stage>(
    stage: &mut S,
    engine: &mut Engine<S::Backend>,
    plan: &Plan,
) -> Result<Outcome, String> {
    let mut soak = Soak {
        stage,
        engine,
        random: Random(plan.seed | 1),
        open: Vec::new(),
        outcome: Outcome {
            rounds: 0,
            overlays_opened: 0,
            changes: 0,
            slowest_call: Duration::ZERO,
            gauges: Vec::new(),
            problems: Vec::new(),
        },
    };
    soak.crowd(plan)?;

    let started = Instant::now();
    let mut readings: Vec<Vec<Gauge>> = Vec::new();
    while started.elapsed() < plan.time || readings.len() < WARM_UP_ROUNDS + FEWEST_ROUNDS {
        soak.round(plan)?;
        readings.push(soak.stage.gauges(soak.engine)?);
        if soak.outcome.problems.len() > 20 {
            break;
        }
    }
    let mut outcome = soak.outcome;
    outcome.rounds = readings.len();
    if outcome.slowest_call > SLOWEST_CALL {
        outcome
            .problems
            .push(format!("an engine call took {:?}", outcome.slowest_call));
    }
    judge(&readings, &mut outcome);
    Ok(outcome)
}

/// Compares what was held in the first third of the rounds with the last.
/// The middle value of each, so that one odd reading decides nothing.
fn judge(readings: &[Vec<Gauge>], outcome: &mut Outcome) {
    let judged = readings.get(WARM_UP_ROUNDS..).unwrap_or_default();
    let third = (judged.len() / 3).max(1);
    let Some(first) = judged.first() else {
        return;
    };
    for (index, gauge) in first.iter().enumerate() {
        let middle = |rounds: &[Vec<Gauge>]| {
            let mut values: Vec<f64> = rounds
                .iter()
                .filter_map(|round| round.get(index))
                .map(|gauge| gauge.value)
                .collect();
            values.sort_by(f64::total_cmp);
            values.get(values.len() / 2).copied().unwrap_or(gauge.value)
        };
        let start = middle(&judged[..third]);
        let end = middle(&judged[judged.len() - third..]);
        if end - start > gauge.may_grow {
            outcome.problems.push(format!(
                "{} grew from {start:.1} to {end:.1}, more than {:.1}",
                gauge.name, gauge.may_grow
            ));
        }
        outcome
            .gauges
            .push((gauge.name, start, end, gauge.may_grow));
    }
}

struct Soak<'a, S: Stage> {
    stage: &'a mut S,
    engine: &'a mut Engine<S::Backend>,
    random: Random,
    open: Vec<OverlayId>,
    outcome: Outcome,
}

impl<S: Stage> Soak<'_, S> {
    /// Calls the engine and hands it what the backend reported, like the
    /// app's event thread.
    fn call<R: Send>(
        &mut self,
        what: &str,
        work: impl FnOnce(&mut Engine<S::Backend>) -> Result<R, EngineError> + Send,
    ) -> Result<Option<R>, String> {
        let events = self.stage.events();
        let started = Instant::now();
        let result = self.stage.call(self.engine, move |engine| {
            for event in events {
                engine.handle_event(event);
            }
            work(engine)
        })?;
        self.outcome.slowest_call = self.outcome.slowest_call.max(started.elapsed());
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                self.outcome.problems.push(format!("{what}: {error}"));
                Ok(None)
            }
        }
    }

    fn create(&mut self, request: CreateOverlay) -> Result<(), String> {
        let created = self.call("open an overlay", |engine| engine.create_overlay(&request))?;
        if let Some(overlay) = created {
            self.open.push(overlay.id);
            self.outcome.overlays_opened += 1;
        }
        Ok(())
    }

    fn close_everything(&mut self, plan: &Plan) -> Result<(), String> {
        self.call("close everything", |engine| Ok(engine.close_all()))?;
        self.open.clear();
        self.stage.rest(plan.settle);
        let held = self.stage.held(self.engine);
        if held != Held::default() {
            self.outcome.problems.push(format!(
                "{} captures and {} overlay windows were left after everything was closed",
                held.sessions, held.surfaces
            ));
        }
        Ok(())
    }

    /// Many overlays at once: every one of them draws.
    fn crowd(&mut self, plan: &Plan) -> Result<(), String> {
        let sources = self.stage.open_sources(self.engine)?;
        for index in 0..plan.crowd {
            let (target, _) = sources[index % sources.len()];
            let (column, row) = (index as i32 % 6, index as i32 / 6);
            self.create(CreateOverlay {
                frame: Some(Rect::new(10 + column * 165, 10 + row * 100, 160, 90)),
                refresh_rate: Some(RefreshRate::Fps30),
                ..CreateOverlay::of(target)
            })?;
        }
        let started = Instant::now();
        let mut drawn = 0;
        while drawn < self.open.len() && started.elapsed() < Duration::from_secs(10) {
            self.stage.rest(Duration::from_millis(100));
            drawn = self.stage.drawn(self.engine);
        }
        if drawn < plan.crowd {
            self.outcome.problems.push(format!(
                "of {} overlays open at once only {drawn} drew something",
                plan.crowd
            ));
        }
        self.sessions_are_shared(sources.len());
        self.close_everything(plan)?;
        self.stage.close_sources();
        Ok(())
    }

    fn sessions_are_shared(&mut self, sources: usize) {
        let sessions = self.engine.stats().sessions;
        if sessions > sources {
            self.outcome
                .problems
                .push(format!("{sessions} captures ran for {sources} sources"));
        }
    }

    fn round(&mut self, plan: &Plan) -> Result<(), String> {
        let sources = self.stage.open_sources(self.engine)?;
        let started = Instant::now();
        while started.elapsed() < plan.round {
            self.step(plan, &sources)?;
            self.sessions_are_shared(sources.len());
            let pause = self.random.below(12);
            self.stage.rest(Duration::from_millis(u64::from(pause)));
        }
        // The sources go while overlays still show them.
        self.stage.close_sources();
        self.stage.rest(Duration::from_millis(100));
        self.call("look for lost sources", |engine| Ok(engine.recover()))?;
        self.close_everything(plan)
    }

    fn step(&mut self, plan: &Plan, sources: &[(CaptureTarget, Size)]) -> Result<(), String> {
        let dice = self.random.below(100);
        let few = self.open.len() < plan.overlays / 2;
        if self.open.is_empty() || (self.open.len() < plan.overlays && (dice < 15 || few)) {
            let (target, size) = sources[self.random.below(sources.len() as u32) as usize];
            let request = CreateOverlay {
                crop: self.random.crop(size),
                frame: Some(self.random.frame()),
                refresh_rate: Some(self.random.rate()),
                style: self.random.one_in(3).then(|| self.random.style()),
                sensitive: Some(self.random.one_in(4)),
                ..CreateOverlay::of(target)
            };
            return self.create(request);
        }
        let index = self.random.below(self.open.len() as u32) as usize;
        match dice {
            15..30 => {
                let id = self.open.swap_remove(index);
                self.call("close an overlay", |engine| engine.close_overlay(id))?;
            }
            30..32 => {
                self.call("list the sources", |engine| engine.list_sources())?;
            }
            32..35 => {
                self.call("switch privacy mode", |engine| {
                    let on = engine.privacy_mode();
                    Ok(engine.set_privacy_mode(!on))
                })?;
            }
            _ => {
                let id = self.open[index];
                let patch = self.random.patch(sources);
                self.outcome.changes += 1;
                self.call("change an overlay", |engine| {
                    engine.update_overlay(id, &patch)
                })?;
            }
        }
        Ok(())
    }
}

/// Everything the engine may be asked with, from a number that makes a run
/// repeatable (xorshift64).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 32) % u64::from(limit.max(1))) as u32
    }

    fn one_in(&mut self, count: u32) -> bool {
        self.below(count) == 0
    }

    fn rate(&mut self) -> RefreshRate {
        RefreshRate::ALL[self.below(3) as usize]
    }

    fn frame(&mut self) -> Rect {
        Rect::new(
            self.below(700) as i32,
            self.below(500) as i32,
            80 + self.below(400),
            60 + self.below(300),
        )
    }

    fn crop(&mut self, source: Size) -> Option<Rect> {
        self.one_in(2).then(|| {
            let (width, height) = (source.width / 2, source.height / 2);
            Rect::new(
                self.below(width) as i32,
                self.below(height) as i32,
                width,
                height,
            )
        })
    }

    fn style(&mut self) -> OverlayStyle {
        OverlayStyle {
            corner_radius: self.below(40) as u16,
            border_width: self.below(8) as u16,
            border_color: Color::rgba(200, 80, 40, 255),
            shadow: self.one_in(2),
            background: Color::BLACK,
        }
    }

    fn view(&mut self) -> ViewSpec {
        ViewSpec {
            fit: ContentFit::default(),
            zoom_percent: 100 + self.below(700) as u16,
            pan_x: self.below(2000) as i16 - 1000,
            pan_y: self.below(2000) as i16 - 1000,
        }
    }

    fn patch(&mut self, sources: &[(CaptureTarget, Size)]) -> OverlayPatch {
        let mut patch = OverlayPatch::default();
        match self.below(11) {
            0 => patch.visible = Some(!self.one_in(3)),
            1 => patch.frozen = Some(self.one_in(2)),
            2 | 3 => patch.frame = Some(self.frame()),
            4 => patch.opacity_percent = Some(20 + self.below(81) as u8),
            5 => patch.style = Some(self.style()),
            6 => patch.view = Some(self.view()),
            7 => patch.refresh_rate = Some(self.rate()),
            8 => patch.click_through = Some(self.one_in(2)),
            9 => patch.exclude_from_capture = Some(self.one_in(2)),
            _ => {
                let (target, size) = sources[self.below(sources.len() as u32) as usize];
                patch.target = Some(target);
                patch.crop = Some(self.crop(size));
            }
        }
        patch
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use ulo_core::engine::fake::{FakeBackend, FakeHandle};
    use ulo_core::engine::{EngineSettings, EventSink};

    use super::*;

    struct FakeStage {
        fake: FakeHandle,
        events: Receiver<BackendEvent>,
        /// What one round leaves behind.
        leak: f64,
        held: f64,
    }

    impl Stage for FakeStage {
        type Backend = FakeBackend;

        fn open_sources(
            &mut self,
            engine: &mut Engine<FakeBackend>,
        ) -> Result<Vec<(CaptureTarget, Size)>, String> {
            let sources = engine.list_sources().map_err(|error| error.to_string())?;
            Ok(sources
                .monitors
                .iter()
                .map(|monitor| {
                    let size = Size::new(monitor.bounds.width, monitor.bounds.height);
                    (CaptureTarget::monitor(monitor.id), size)
                })
                .collect())
        }

        fn close_sources(&mut self) {}

        fn call<R: Send>(
            &mut self,
            engine: &mut Engine<FakeBackend>,
            work: impl FnOnce(&mut Engine<FakeBackend>) -> R + Send,
        ) -> Result<R, String> {
            Ok(work(engine))
        }

        fn rest(&mut self, _time: Duration) {}

        fn events(&mut self) -> Vec<BackendEvent> {
            self.events.try_iter().collect()
        }

        fn drawn(&mut self, engine: &Engine<FakeBackend>) -> usize {
            engine.stats().overlays
        }

        fn held(&mut self, _engine: &Engine<FakeBackend>) -> Held {
            let stats = self.fake.stats();
            Held {
                sessions: stats.live_sessions,
                surfaces: stats.live_surfaces,
            }
        }

        fn gauges(&mut self, _engine: &Engine<FakeBackend>) -> Result<Vec<Gauge>, String> {
            self.held += self.leak;
            Ok(vec![Gauge {
                name: "things",
                value: self.held,
                may_grow: 2.0,
            }])
        }
    }

    fn soak(leak: f64) -> Outcome {
        let (sender, events) = channel();
        let backend = FakeBackend::with_sample_sources(EventSink::new(move |event| {
            let _ = sender.send(event);
        }));
        let mut stage = FakeStage {
            fake: backend.handle(),
            events,
            leak,
            held: 100.0,
        };
        let mut engine = Engine::new(backend, EngineSettings::default());
        let plan = Plan {
            time: Duration::from_millis(200),
            round: Duration::from_millis(20),
            settle: Duration::ZERO,
            ..Plan::lasting(Duration::ZERO)
        };
        run(&mut stage, &mut engine, &plan).expect("runs")
    }

    #[test]
    fn overlays_opened_and_changed_at_random_leave_nothing_behind() {
        let outcome = soak(0.0);
        assert_eq!(outcome.problems, Vec::<String>::new());
        assert!(outcome.rounds >= WARM_UP_ROUNDS + FEWEST_ROUNDS);
        assert!(outcome.overlays_opened > 24 && outcome.changes > 0);
    }

    #[test]
    fn what_grows_from_round_to_round_is_a_leak() {
        let outcome = soak(1.0);
        assert_eq!(outcome.problems.len(), 1);
        assert!(outcome.problems[0].starts_with("things grew from"));
    }

    #[test]
    fn one_odd_reading_is_no_leak() {
        let gauge = |value| {
            vec![Gauge {
                name: "things",
                value,
                may_grow: 1.0,
            }]
        };
        let readings: Vec<_> = [
            90.0, 95.0, 100.0, 100.0, 100.0, 100.0, 100.0, 100.0, 100.0, 100.0, 900.0,
        ]
        .map(gauge)
        .to_vec();
        let mut outcome = soak(0.0);
        outcome.gauges.clear();
        judge(&readings, &mut outcome);
        assert_eq!(outcome.problems, Vec::<String>::new());
        assert_eq!(outcome.gauges, [("things", 100.0, 100.0, 1.0)]);
    }
}
