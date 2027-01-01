//! Thread priority and CPU time helpers on Android.

use std::time::Duration;

pub struct ProAudio {}

pub fn pro_audio() -> Option<ProAudio> {
    None
}

pub fn raise_priority() -> bool {
    false
}

pub fn lower_priority() -> bool {
    false
}

pub fn user_and_kernel_time() -> Option<(Duration, Duration)> {
    thread_cpu_time().map(|t| (t, Duration::ZERO))
}

fn thread_cpu_time() -> Option<Duration> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid out pointer to a local.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } != 0 {
        return None;
    }
    Some(Duration::new(
        ts.tv_sec.max(0) as u64,
        ts.tv_nsec.max(0) as u32,
    ))
}

#[cfg(feature = "perf")]
pub fn cpu_time() -> Option<Duration> {
    thread_cpu_time()
}

#[cfg(feature = "perf")]
pub fn cycles() -> Option<u64> {
    None
}

#[cfg(feature = "perf")]
pub fn process_cycles() -> Option<u64> {
    None
}
