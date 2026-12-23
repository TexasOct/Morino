//! Cross-platform dual-clock primitives for sleep detection and deadline semantics.
//!
//! `Instant::now()` pauses during deep sleep on Darwin (`CLOCK_UPTIME_RAW`) and
//! Linux/Android (`CLOCK_MONOTONIC`), yet keeps advancing on Windows (`QPC`).
//! Separating `awake` time (pauses in sleep) from `continuous` time (advances in
//! sleep) lets every platform detect suspend gaps without NTP jumps while
//! choosing the right clock for local timeouts versus wall-clock countdowns.

use std::time::Duration;

/// Paired reading of sleep-pausing (`awake`) and sleep-advancing (`continuous`) clocks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClockSample {
    pub awake: Duration,
    pub continuous: Duration,
}

/// Measured elapsed durations across a detected sleep or suspension gap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SleepGap {
    pub sleep_duration: Duration,
    pub continuous_elapsed: Duration,
    pub awake_elapsed: Duration,
}

/// Read both clocks from the host operating system.
pub fn sample() -> ClockSample {
    platform_sample()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn platform_sample() -> ClockSample {
    ClockSample {
        awake: read_posix_clock(libc::CLOCK_UPTIME_RAW),
        continuous: read_posix_clock(libc::CLOCK_MONOTONIC_RAW),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn platform_sample() -> ClockSample {
    ClockSample {
        awake: read_posix_clock(libc::CLOCK_MONOTONIC),
        continuous: read_posix_clock(libc::CLOCK_BOOTTIME),
    }
}

#[cfg(unix)]
fn read_posix_clock(clock_id: libc::clockid_t) -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid writable `timespec` pointer for `clock_gettime`.
    let rc = unsafe { libc::clock_gettime(clock_id, &mut ts) };
    if rc != 0 || ts.tv_sec < 0 || ts.tv_nsec < 0 {
        return Duration::ZERO;
    }
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

#[cfg(windows)]
fn platform_sample() -> ClockSample {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryUnbiasedInterruptTime(unbiased_time: *mut u64) -> i32;
        fn QueryInterruptTime(interrupt_time: *mut u64) -> i32;
    }

    let mut awake_100ns = 0_u64;
    let mut continuous_100ns = 0_u64;
    // SAFETY: Valid writable out-pointers; Windows returns 100-nanosecond ticks.
    unsafe {
        let _ = QueryUnbiasedInterruptTime(&mut awake_100ns);
        let _ = QueryInterruptTime(&mut continuous_100ns);
    }
    let from_100ns = |ticks: u64| {
        let secs = ticks / 10_000_000;
        let nanos = ((ticks % 10_000_000) * 100) as u32;
        Duration::new(secs, nanos)
    };
    ClockSample {
        awake: from_100ns(awake_100ns),
        continuous: from_100ns(continuous_100ns),
    }
}

#[cfg(not(any(unix, windows)))]
fn platform_sample() -> ClockSample {
    use std::{
        sync::OnceLock,
        time::{Instant, SystemTime},
    };

    static ORIGIN: OnceLock<(Instant, SystemTime)> = OnceLock::new();
    let (origin_instant, origin_wall) = *ORIGIN.get_or_init(|| (Instant::now(), SystemTime::now()));
    ClockSample {
        awake: origin_instant.elapsed(),
        continuous: SystemTime::now()
            .duration_since(origin_wall)
            .unwrap_or_default(),
    }
}

/// Detects system suspend or prolonged scheduler stall between polls.
pub struct SleepGapDetector {
    last: ClockSample,
}

impl Default for SleepGapDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl SleepGapDetector {
    pub fn new() -> Self {
        Self::with_sample(sample())
    }

    pub fn with_sample(initial: ClockSample) -> Self {
        Self { last: initial }
    }

    pub fn poll(&mut self, sleep_threshold: Duration, scheduler_gap: Duration) -> Option<SleepGap> {
        self.poll_sample(sample(), sleep_threshold, scheduler_gap)
    }

    pub fn poll_sample(
        &mut self,
        now: ClockSample,
        sleep_threshold: Duration,
        scheduler_gap: Duration,
    ) -> Option<SleepGap> {
        let awake_elapsed = now.awake.saturating_sub(self.last.awake);
        let continuous_elapsed = now.continuous.saturating_sub(self.last.continuous);
        self.last = now;
        let sleep_duration = continuous_elapsed.saturating_sub(awake_elapsed);
        if sleep_duration >= sleep_threshold || continuous_elapsed >= scheduler_gap {
            Some(SleepGap {
                sleep_duration,
                continuous_elapsed,
                awake_elapsed,
            })
        } else {
            None
        }
    }
}

/// Deadline measured on the sleep-pausing `awake` clock for local operation budgets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AwakeDeadline(Duration);

impl AwakeDeadline {
    pub fn after(timeout: Duration) -> Self {
        Self::after_from(sample(), timeout)
    }

    pub fn after_from(now: ClockSample, timeout: Duration) -> Self {
        Self(now.awake.saturating_add(timeout))
    }

    pub fn is_expired(self) -> bool {
        self.is_expired_at(sample())
    }

    pub fn is_expired_at(self, now: ClockSample) -> bool {
        now.awake >= self.0
    }
}

/// Deadline measured on the sleep-advancing `continuous` clock for real wall-clock expiries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContinuousDeadline(Duration);

impl ContinuousDeadline {
    pub fn after(timeout: Duration) -> Self {
        Self::after_from(sample(), timeout)
    }

    pub fn after_from(now: ClockSample, timeout: Duration) -> Self {
        Self(now.continuous.saturating_add(timeout))
    }

    pub fn remaining(self) -> Duration {
        self.remaining_at(sample())
    }

    pub fn remaining_at(self, now: ClockSample) -> Duration {
        self.0.saturating_sub(now.continuous)
    }

    pub fn is_expired(self) -> bool {
        self.is_expired_at(sample())
    }

    pub fn is_expired_at(self, now: ClockSample) -> bool {
        now.continuous >= self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_secs(awake: u64, continuous: u64) -> ClockSample {
        ClockSample {
            awake: Duration::from_secs(awake),
            continuous: Duration::from_secs(continuous),
        }
    }

    #[test]
    fn normal_tick_reports_no_sleep_gap() {
        let mut detector = SleepGapDetector::with_sample(sample_secs(10, 10));
        let next = ClockSample {
            awake: Duration::from_millis(10_100),
            continuous: Duration::from_millis(10_100),
        };
        assert_eq!(
            detector.poll_sample(next, Duration::from_secs(2), Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn darwin_and_android_sleep_with_frozen_awake_clock_is_detected() {
        let mut detector = SleepGapDetector::with_sample(sample_secs(10, 10));
        let after_sleep = ClockSample {
            awake: Duration::from_millis(10_100),
            continuous: Duration::from_secs(610),
        };
        let gap = detector
            .poll_sample(after_sleep, Duration::from_secs(2), Duration::from_secs(5))
            .expect("sleep gap must be detected");
        assert_eq!(gap.awake_elapsed, Duration::from_millis(100));
        assert_eq!(gap.continuous_elapsed, Duration::from_secs(600));
        assert_eq!(gap.sleep_duration, Duration::from_millis(599_900));
    }

    #[test]
    fn windows_sleep_with_advancing_continuous_clock_and_scheduler_stall_are_detected() {
        let mut detector = SleepGapDetector::with_sample(sample_secs(10, 10));
        let gap = detector
            .poll_sample(
                sample_secs(16, 16),
                Duration::from_secs(2),
                Duration::from_secs(5),
            )
            .expect("prolonged continuous stall must be detected");
        assert_eq!(gap.sleep_duration, Duration::ZERO);
        assert_eq!(gap.continuous_elapsed, Duration::from_secs(6));
    }

    #[test]
    fn awake_deadline_ignores_sleep_while_continuous_deadline_advances() {
        let start = sample_secs(100, 100);
        let awake = AwakeDeadline::after_from(start, Duration::from_secs(30));
        let continuous = ContinuousDeadline::after_from(start, Duration::from_secs(180));

        // System slept 120 seconds while awake clock moved only 1 second.
        let wake = sample_secs(101, 221);
        assert!(!awake.is_expired_at(wake));
        assert!(!continuous.is_expired_at(wake));
        assert_eq!(continuous.remaining_at(wake), Duration::from_secs(59));

        // After another 60 seconds awake, both awake (61s > 30s) and continuous (181s > 180s) expire.
        let later = sample_secs(161, 281);
        assert!(awake.is_expired_at(later));
        assert!(continuous.is_expired_at(later));
        assert_eq!(continuous.remaining_at(later), Duration::ZERO);
    }
}
