//! Bounded wire-compatible duration serialization helpers.

use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

/// Longest elapsed interval a serialized payload may carry (30 days).
pub const MAX_ELAPSED_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

/// Nonnegative elapsed milliseconds bounded by [`MAX_ELAPSED_MS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BoundedElapsedMs(u64);

impl BoundedElapsedMs {
    pub(crate) fn new(millis: u64) -> Result<Self, String> {
        if millis > MAX_ELAPSED_MS {
            return Err(format!(
                "elapsed {millis}ms exceeds the {MAX_ELAPSED_MS}ms wire bound"
            ));
        }
        Ok(Self(millis))
    }

    pub(crate) fn saturating(duration: Duration) -> Self {
        Self(
            u64::try_from(duration.as_millis())
                .unwrap_or(u64::MAX)
                .min(MAX_ELAPSED_MS),
        )
    }

    pub(crate) const fn duration(self) -> Duration {
        Duration::from_millis(self.0)
    }
}

impl Serialize for BoundedElapsedMs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for BoundedElapsedMs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let millis = u64::deserialize(deserializer)?;
        Self::new(millis).map_err(D::Error::custom)
    }
}

pub(crate) mod optional_elapsed_ms {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::BoundedElapsedMs;

    pub(crate) fn serialize<S: Serializer>(
        value: &Option<Duration>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .map(BoundedElapsedMs::saturating)
            .serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Duration>, D::Error> {
        Option::<BoundedElapsedMs>::deserialize(deserializer)
            .map(|value| value.map(BoundedElapsedMs::duration))
    }
}

pub(crate) mod work_duration_variant {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::BoundedElapsedMs;

    #[derive(Serialize, Deserialize)]
    struct WorkDurationRepr {
        elapsed_ms: BoundedElapsedMs,
    }

    pub(crate) fn serialize<S: Serializer>(
        value: &Duration,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        WorkDurationRepr {
            elapsed_ms: BoundedElapsedMs::saturating(*value),
        }
        .serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Duration, D::Error> {
        WorkDurationRepr::deserialize(deserializer).map(|repr| repr.elapsed_ms.duration())
    }
}
