//! Resource use of the current process, for benchmarks and leak tests.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount,
    GetProcessTimes,
};

use crate::error::{Context, Result};

/// What the process is using at one moment.
#[derive(Debug, Clone, Copy)]
pub struct ProcessSnapshot {
    /// When the snapshot was taken.
    pub taken_at: Instant,
    /// CPU time used so far, in kernel and user mode, over all threads.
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
                cpu_time: filetime(kernel) + filetime(user),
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
        assert!(after.cpu_percent_since(&before) > 20.0);
    }
}
