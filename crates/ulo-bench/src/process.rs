//! CPU time and memory of the current process.

use std::time::{Duration, Instant};

/// A point-in-time reading. Two readings give CPU usage over the time between.
#[derive(Debug, Clone, Copy)]
pub struct ProcessSample {
    pub taken_at: Instant,
    /// User plus kernel CPU time consumed since the process started.
    pub cpu_time: Duration,
    /// Memory charged to the process, in bytes. On macOS this is the physical
    /// footprint (what Activity Monitor shows), elsewhere the resident size.
    pub memory_bytes: u64,
}

impl ProcessSample {
    /// Reads the current process. `None` where the platform is not supported.
    pub fn now() -> Option<Self> {
        let (cpu_time, memory_bytes) = imp::read()?;
        Some(Self {
            taken_at: Instant::now(),
            cpu_time,
            memory_bytes,
        })
    }

    /// CPU usage since `earlier`, in percent of one core.
    pub fn cpu_percent_since(&self, earlier: &ProcessSample) -> f64 {
        let wall = self.taken_at.duration_since(earlier.taken_at).as_secs_f64();
        if wall <= 0.0 {
            return 0.0;
        }
        self.cpu_time.saturating_sub(earlier.cpu_time).as_secs_f64() / wall * 100.0
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::time::Duration;

    pub fn read() -> Option<(Duration, u64)> {
        // SAFETY: an all-zero rusage_info_v2 is a valid value of this plain C struct.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: the buffer is a rusage_info_v2, which is what the
        // RUSAGE_INFO_V2 flavor writes, and it outlives the call.
        let status = unsafe {
            libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&raw mut info).cast())
        };
        if status != 0 {
            return None;
        }
        Some((
            mach_ticks_to_duration(info.ri_user_time + info.ri_system_time),
            info.ri_phys_footprint,
        ))
    }

    #[repr(C)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        // Declared here because the `libc` crate deprecated its binding.
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
    }

    /// `proc_pid_rusage` reports CPU time in Mach ticks, which are not
    /// nanoseconds on Apple Silicon.
    fn mach_ticks_to_duration(ticks: u64) -> Duration {
        let mut timebase = MachTimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: the pointer is to a live, writable struct with the layout
        // of the system's mach_timebase_info_data_t.
        let status = unsafe { mach_timebase_info(&raw mut timebase) };
        if status != 0 || timebase.denom == 0 {
            return Duration::from_nanos(ticks);
        }
        let nanos = u128::from(ticks) * u128::from(timebase.numer) / u128::from(timebase.denom);
        Duration::from_nanos(nanos.min(u128::from(u64::MAX)) as u64)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::time::Duration;

    pub fn read() -> Option<(Duration, u64)> {
        // SAFETY: an all-zero rusage is a valid value of this plain C struct.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: the pointer is to a live, writable rusage.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &raw mut usage) } != 0 {
            return None;
        }
        let time = |t: libc::timeval| {
            Duration::from_secs(t.tv_sec.max(0) as u64)
                + Duration::from_micros(t.tv_usec.max(0) as u64)
        };
        let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
        let resident_pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0) as u64;
        Some((
            time(usage.ru_utime) + time(usage.ru_stime),
            resident_pages * page,
        ))
    }
}

#[cfg(not(unix))]
mod imp {
    use std::time::Duration;

    // Filled in by the Windows track (GetProcessTimes, GetProcessMemoryInfo).
    pub fn read() -> Option<(Duration, u64)> {
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_the_current_process() {
        let first = ProcessSample::now().expect("supported on unix");
        assert!(first.memory_bytes > 0);

        // Burn a little CPU so the second reading must be larger.
        let mut x = 0u64;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(50) {
            x = std::hint::black_box(x.wrapping_add(1));
        }
        let second = ProcessSample::now().expect("supported on unix");
        assert!(second.cpu_time > first.cpu_time);
        let percent = second.cpu_percent_since(&first);
        assert!(percent > 10.0, "busy loop measured as {percent} %");
    }
}
