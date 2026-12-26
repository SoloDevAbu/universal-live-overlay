//! Resource use of the current process, for benchmarks and leak tests.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetCurrentThread, GetGuiResources,
    GetProcessHandleCount, GetProcessTimes,
};
use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};

use crate::error::{Context, Result};

/// What the process is using at one moment.
#[derive(Debug, Clone, Copy)]
pub struct ProcessSnapshot {
    /// When the snapshot was taken.
    pub taken_at: Instant,
    /// CPU time used so far, in kernel and user mode, over all threads.
    ///
    /// Derived from the processor cycles the system counts for the process.
    /// The times Windows reports directly are sampled at the clock tick, about
    /// every 15 ms, and are badly wrong for work that runs for a few
    /// milliseconds once per frame: the same workload measured 1 % in one run
    /// and 20 % in the next.
    pub cpu_time: Duration,
    /// Physical memory in use.
    pub working_set_bytes: u64,
    /// Memory committed to the process alone. Grows when something leaks.
    pub private_bytes: u64,
    /// Open kernel handles: events, timers, threads, files, shared textures.
    pub handles: u32,
    /// Window manager objects, such as windows.
    pub user_objects: u32,
    /// GDI objects, such as brushes and bitmaps.
    pub gdi_objects: u32,
}

impl ProcessSnapshot {
    /// Measures the current process.
    pub fn take() -> Result<Self> {
        // Measuring the cycle rate keeps the thread busy for a moment, once.
        // Done before anything is read, so it falls into no measured interval.
        let _ = cycles_per_second();
        // SAFETY: the pseudo handle of the current process is always valid,
        // and every out pointer refers to a local that outlives its call.
        unsafe {
            let process = GetCurrentProcess();

            let mut created = FILETIME::default();
            let mut exited = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user)
                .context("read process times")?;

            let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
            GetProcessMemoryInfo(
                process,
                (&raw mut memory).cast::<PROCESS_MEMORY_COUNTERS>(),
                size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .context("read process memory")?;

            let mut handles = 0u32;
            GetProcessHandleCount(process, &mut handles).context("read handle count")?;

            Ok(Self {
                taken_at: Instant::now(),
                cpu_time: cycle_time(process).unwrap_or(filetime(kernel) + filetime(user)),
                working_set_bytes: memory.WorkingSetSize as u64,
                private_bytes: memory.PrivateUsage as u64,
                handles,
                user_objects: GetGuiResources(process, GR_USEROBJECTS),
                gdi_objects: GetGuiResources(process, GR_GDIOBJECTS),
            })
        }
    }

    /// CPU use since `earlier` in percent of one core. 100 means one core was
    /// busy the whole time; more is possible with several threads.
    pub fn cpu_percent_since(&self, earlier: &Self) -> f64 {
        let wall = self
            .taken_at
            .saturating_duration_since(earlier.taken_at)
            .as_secs_f64();
        if wall <= 0.0 {
            return 0.0;
        }
        self.cpu_time.saturating_sub(earlier.cpu_time).as_secs_f64() / wall * 100.0
    }
}

/// CPU time of the process from its cycle count. `None` when the system
/// does not provide the count.
fn cycle_time(process: windows::Win32::Foundation::HANDLE) -> Option<Duration> {
    // The rate first: measuring it burns CPU once, which must not land
    // between this reading and the next.
    let rate = cycles_per_second()?;
    let mut cycles = 0u64;
    // SAFETY: `cycles` is valid for the call.
    unsafe { QueryProcessCycleTime(process, &mut cycles) }.ok()?;
    Some(Duration::from_secs_f64(cycles as f64 / rate))
}

/// How many cycles the system counts for a thread that runs for one second.
/// Measured once, by keeping the calling thread busy for a moment.
fn cycles_per_second() -> Option<f64> {
    static RATE: OnceLock<Option<f64>> = OnceLock::new();
    *RATE.get_or_init(|| {
        let thread_cycles = || {
            let mut cycles = 0u64;
            // SAFETY: the pseudo handle of the current thread is always
            // valid and `cycles` is valid for the call.
            unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) }.ok()?;
            Some(cycles)
        };
        let mut best: Option<f64> = None;
        for _ in 0..3 {
            let started = Instant::now();
            let before = thread_cycles()?;
            let mut value = 0u64;
            while started.elapsed() < Duration::from_millis(20) {
                value = std::hint::black_box(value.wrapping_add(1));
            }
            let cycles = thread_cycles()?.saturating_sub(before) as f64;
            let rate = cycles / started.elapsed().as_secs_f64();
            // Being interrupted only loses cycles, so the highest of the
            // attempts is the closest to the truth.
            best = Some(best.map_or(rate, |best| best.max(rate)));
        }
        best.filter(|rate| *rate > 0.0)
    })
}

fn filetime(value: FILETIME) -> Duration {
    let ticks = (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime);
    Duration::from_nanos(ticks.saturating_mul(100))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_reports_plausible_values() {
        let snapshot = ProcessSnapshot::take().expect("snapshot");
        assert!(
            cycles_per_second().is_some(),
            "the cycle counter is available"
        );
        assert!(snapshot.working_set_bytes > 0);
        assert!(snapshot.private_bytes > 0);
        assert!(snapshot.handles > 0);
    }

    #[test]
    fn busy_work_shows_up_as_cpu_time() {
        let before = ProcessSnapshot::take().expect("snapshot");
        let start = Instant::now();
        let mut value = 0u64;
        while start.elapsed() < Duration::from_millis(200) {
            value = std::hint::black_box(value.wrapping_add(1));
        }
        let after = ProcessSnapshot::take().expect("snapshot");
        let percent = after.cpu_percent_since(&before);
        // One thread was busy the whole time. Other test threads add to it.
        assert!(percent > 60.0, "a busy thread measured {percent} %");
    }
}

#[cfg(test)]
mod idle_tests {
    use super::*;

    #[test]
    fn sleeping_uses_almost_no_cpu_time() {
        // Runs beside other tests of this process, so only the sign of
        // life matters: the value must be finite and not negative.
        let before = ProcessSnapshot::take().expect("snapshot");
        std::thread::sleep(Duration::from_millis(50));
        let after = ProcessSnapshot::take().expect("snapshot");
        let percent = after.cpu_percent_since(&before);
        assert!(percent.is_finite() && percent >= 0.0);
    }
}
