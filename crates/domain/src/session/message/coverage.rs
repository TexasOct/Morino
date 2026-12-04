//! Source-adapter proof of how normalized blocks cover an opaque source value.
//! Consumers may inspect metadata generically; they must not decode it to recover
//! message semantics. A full-envelope fallback borrows the message's retained raw
//! value rather than storing a second copy of that potentially large envelope.
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::session::history::HistoryRaw;

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct PayloadCoverage {
    additional: Arc<[HistoryRaw]>,
    owns_payload: bool,
}

#[derive(Serialize, Deserialize)]
struct PayloadCoverageRepr {
    additional: Vec<HistoryRaw>,
    owns_payload: bool,
}

impl Serialize for PayloadCoverage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct PayloadCoverageRef<'a> {
            additional: &'a [HistoryRaw],
            owns_payload: bool,
        }
        PayloadCoverageRef {
            additional: &self.additional,
            owns_payload: self.owns_payload,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PayloadCoverage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let repr = PayloadCoverageRepr::deserialize(deserializer)?;
        Ok(if repr.owns_payload {
            Self::source_envelope()
        } else {
            Self {
                additional: repr.additional.into(),
                owns_payload: false,
            }
        })
    }
}

impl PayloadCoverage {
    /// The adapter proved block correspondence. Distinct opaque source metadata
    /// remains independently inspectable, in source order.
    pub fn normalized(additional: Vec<Value>) -> Self {
        Self {
            additional: additional.into_iter().map(HistoryRaw::compact).collect(),
            owns_payload: false,
        }
    }

    /// The adapter could not prove content decomposition. Display the retained
    /// source envelope once; do not additionally display its normalized blocks.
    pub fn source_envelope() -> Self {
        Self {
            additional: Arc::default(),
            owns_payload: true,
        }
    }

    pub fn owns_payload(&self) -> bool {
        self.owns_payload
    }

    pub fn additional(&self) -> &[HistoryRaw] {
        &self.additional
    }
}

#[cfg(test)]
mod tests {
    use super::PayloadCoverage;

    #[test]
    fn additional_evidence_preserves_raw_json_and_ownership() {
        let source = r#"{"additional":[{"z": -0.0, "text": "\u4f60"},null],"owns_payload":false}"#;
        let coverage: PayloadCoverage = serde_json::from_str(source).unwrap();
        assert_eq!(coverage.additional().len(), 2);
        assert_eq!(serde_json::to_string(&coverage).unwrap(), source);

        let envelope: PayloadCoverage =
            serde_json::from_str(r#"{"additional":[{"discarded":true}],"owns_payload":true}"#)
                .unwrap();
        assert!(envelope.owns_payload());
        assert!(envelope.additional().is_empty());
    }
}
