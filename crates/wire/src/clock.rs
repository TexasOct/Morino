//! Bounded elapsed/remaining millisecond values crossing the wire.
//!
//! A wire snapshot records elapsed time relative to the producer's encode
//! instant and remaining time relative to the same instant. Consumers rebuild
//! an owned `Instant` when they decode. Nothing here substitutes a local
//! default for an absent producer clock.

use std::time::{Duration, Instant};

use octarium_domain::clock::MAX_ELAPSED_MS;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::error::WireBackendError;

/// Longest elapsed interval a wire payload may carry (30 days).
pub const MAX_WIRE_ELAPSED_MS: u64 = MAX_ELAPSED_MS;
/// Longest remaining interval a wire payload may carry (30 days).
pub const MAX_WIRE_REMAINING_MS: u64 = MAX_WIRE_ELAPSED_MS;

/// A nonnegative elapsed interval bounded by [`MAX_WIRE_ELAPSED_MS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WireElapsedMs(u64);

impl WireElapsedMs {
    pub fn new(millis: u64) -> Result<Self, WireBackendError> {
        if millis > MAX_WIRE_ELAPSED_MS {
            return Err(WireBackendError::invalid(format!(
                "elapsed {millis}ms exceeds the {MAX_WIRE_ELAPSED_MS}ms wire bound"
            )));
        }
        Ok(Self(millis))
    }

    /// Encode already-measured elapsed time, saturating at the wire bound.
    pub fn saturating(duration: Duration) -> Self {
        Self(
            u64::try_from(duration.as_millis())
                .unwrap_or(u64::MAX)
                .min(MAX_WIRE_ELAPSED_MS),
        )
    }

    /// Encode the elapsed interval between `started_at` and `now`.
    pub fn elapsed_since(started_at: Instant, now: Instant) -> Self {
        Self::saturating(now.saturating_duration_since(started_at))
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub const fn duration(self) -> Duration {
        Duration::from_millis(self.0)
    }

    /// Rebuild an owned start instant relative to the decoding clock.
    pub fn started_at(self, now: Instant) -> Result<Instant, WireBackendError> {
        now.checked_sub(self.duration()).ok_or_else(|| {
            WireBackendError::invalid(format!(
                "elapsed {}ms cannot be represented by this process clock",
                self.0
            ))
        })
    }
}

impl Serialize for WireElapsedMs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for WireElapsedMs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let millis = u64::deserialize(deserializer)?;
        Self::new(millis).map_err(D::Error::custom)
    }
}

/// A remaining interval bounded by [`MAX_WIRE_REMAINING_MS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WireRemainingMs(u64);

impl WireRemainingMs {
    pub fn new(millis: u64) -> Result<Self, WireBackendError> {
        if millis > MAX_WIRE_REMAINING_MS {
            return Err(WireBackendError::invalid(format!(
                "remaining {millis}ms exceeds the {MAX_WIRE_REMAINING_MS}ms wire bound"
            )));
        }
        Ok(Self(millis))
    }

    /// Encode remaining time, rounding up so a positive deadline does not
    /// arrive already expired.
    pub fn ceil(duration: Duration) -> Self {
        let millis = u64::try_from(duration.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX);
        Self(millis.min(MAX_WIRE_REMAINING_MS))
    }

    /// Encode the remaining interval until `deadline` at `now`.
    pub fn until(deadline: Instant, now: Instant) -> Self {
        Self::ceil(deadline.saturating_duration_since(now))
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    /// Rebuild the producer's deadline relative to the decoding clock. A
    /// zero remaining interval becomes a just-expired instant.
    pub fn deadline(self, now: Instant) -> Result<Instant, WireBackendError> {
        let duration = Duration::from_millis(self.0);
        if self.0 == 0 {
            return now
                .checked_sub(Duration::from_millis(1))
                .ok_or_else(|| WireBackendError::invalid("deadline cannot be represented"));
        }
        now.checked_add(duration)
            .ok_or_else(|| WireBackendError::invalid("deadline overflows the process clock"))
    }
}

impl Serialize for WireRemainingMs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for WireRemainingMs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let millis = u64::deserialize(deserializer)?;
        Self::new(millis).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_is_bounded_and_saturating() {
        assert_eq!(
            WireElapsedMs::saturating(Duration::from_secs(2)).get(),
            2_000
        );
        assert_eq!(
            WireElapsedMs::saturating(Duration::from_secs(60 * 60 * 24 * 90)).get(),
            MAX_WIRE_ELAPSED_MS
        );
        assert!(WireElapsedMs::new(MAX_WIRE_ELAPSED_MS + 1).is_err());
        let json = MAX_WIRE_ELAPSED_MS.to_string();
        let decoded: WireElapsedMs = serde_json::from_str(&json).expect("bounded value");
        assert_eq!(decoded.get(), MAX_WIRE_ELAPSED_MS);
        let oversized = (MAX_WIRE_ELAPSED_MS + 1).to_string();
        assert!(serde_json::from_str::<WireElapsedMs>(&oversized).is_err());
        assert!(serde_json::from_str::<WireElapsedMs>("-1").is_err());
    }

    #[test]
    fn remaining_rounds_up_and_rebuilds_an_expired_deadline() {
        assert_eq!(WireRemainingMs::ceil(Duration::from_nanos(1)).get(), 1);
        assert_eq!(WireRemainingMs::ceil(Duration::from_millis(5)).get(), 5);
        let now = Instant::now();
        let expired = now
            .checked_sub(Duration::from_secs(1))
            .expect("past instant");
        assert_eq!(WireRemainingMs::until(expired, now).get(), 0);
        let rebuilt = WireRemainingMs::new(0)
            .expect("zero is representable")
            .deadline(now)
            .expect("a just-expired deadline");
        assert!(rebuilt <= now);
        let later = WireRemainingMs::new(1_000)
            .expect("bounded remaining")
            .deadline(now)
            .expect("a future deadline");
        assert!(later > now);
        let oversized = (MAX_WIRE_REMAINING_MS + 1).to_string();
        assert!(serde_json::from_str::<WireRemainingMs>(&oversized).is_err());
        assert!(serde_json::from_str::<WireRemainingMs>("-1").is_err());
    }

    #[test]
    fn elapsed_start_reconstructs_relative_to_the_decoding_clock() {
        let now = Instant::now();
        let started = WireElapsedMs::saturating(Duration::from_millis(250))
            .started_at(now)
            .expect("a representable start");
        assert_eq!(now.duration_since(started), Duration::from_millis(250));
    }
}
