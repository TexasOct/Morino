//! Source-independent elapsed-time formatting shared by native reading views.
use std::time::Duration;

/// Live work displays only complete seconds, retaining the minute/hour format.
pub(crate) fn whole_duration_text(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}h {}m {}s",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

/// Keep the original factual precision: milliseconds below a second, tenths
/// below a minute, then whole minutes/hours. A 4ms tool must not become 0.0s.
pub fn duration_text(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if elapsed.is_zero() || seconds >= 60 {
        whole_duration_text(seconds)
    } else if seconds >= 1 {
        format!("{seconds}.{}s", elapsed.subsec_millis() / 100)
    } else {
        format!("{}ms", elapsed.as_millis())
    }
}
