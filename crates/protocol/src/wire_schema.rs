//! Wire-schema range carried by the handshake.
//!
//! The protocol version covers framing and frame kinds. This range covers the
//! payload schema owned by `octarium-wire`. Both fields are part of the current
//! handshake; there is no legacy peer to infer a range for.
use serde::{Deserialize, Serialize};

/// Inclusive payload-schema range one peer can speak.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WireSchemaRange {
    /// Lowest schema this peer can decode.
    pub min: u32,
    /// Highest schema this peer can decode.
    pub max: u32,
}

impl WireSchemaRange {
    /// Wrap an inclusive range.
    pub const fn new(min: u32, max: u32) -> Self {
        Self { min, max }
    }

    /// Whether `schema` is inside this range.
    pub const fn contains(self, schema: u32) -> bool {
        schema >= self.min && schema <= self.max
    }

    /// Reject zero or inverted ranges before they reach a peer.
    pub fn validate(self) -> Result<(), &'static str> {
        if self.min == 0 {
            return Err("wire schema minimum must be positive");
        }
        if self.min > self.max {
            return Err("wire schema minimum is above its maximum");
        }
        Ok(())
    }

    /// The overlapping range, if the peers can speak one common schema.
    pub fn intersect(self, other: Self) -> Option<Self> {
        let min = self.min.max(other.min);
        let max = self.max.min(other.max);
        (min <= max).then_some(Self { min, max })
    }

    /// The highest schema both peers can decode.
    pub fn negotiated(self, other: Self) -> Option<u32> {
        self.intersect(other).map(|range| range.max)
    }
}

/// Structured detail for a handshake that could not agree on a payload schema.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireSchemaRefusal {
    /// Lowest schema the refusing peer accepts.
    pub supported_min: u32,
    /// Highest schema the refusing peer accepts.
    pub supported_max: u32,
    /// Lowest schema the peer offered.
    pub received_min: u32,
    /// Highest schema the peer offered.
    pub received_max: u32,
}

impl WireSchemaRefusal {
    /// Describe a server range and the client range it refused.
    pub const fn new(supported: WireSchemaRange, received: WireSchemaRange) -> Self {
        Self {
            supported_min: supported.min,
            supported_max: supported.max,
            received_min: received.min,
            received_max: received.max,
        }
    }
}

/// Highest schema both peers can decode, if any.
pub fn negotiate_wire_schema(client: WireSchemaRange, server: WireSchemaRange) -> Option<u32> {
    client.negotiated(server)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_accepts_every_schema_between_its_bounds() {
        let window = WireSchemaRange::new(8, 9);
        assert!(!window.contains(7));
        assert!(window.contains(8));
        assert!(window.contains(9));
        assert!(!window.contains(10));
    }

    #[test]
    fn zero_and_inverted_ranges_are_rejected() {
        assert!(WireSchemaRange::new(0, 8).validate().is_err());
        assert!(WireSchemaRange::new(9, 8).validate().is_err());
        assert!(WireSchemaRange::new(8, 9).validate().is_ok());
    }

    #[test]
    fn negotiation_picks_the_highest_common_schema() {
        assert_eq!(
            negotiate_wire_schema(WireSchemaRange::new(8, 9), WireSchemaRange::new(8, 10)),
            Some(9)
        );
        assert_eq!(
            negotiate_wire_schema(WireSchemaRange::new(8, 9), WireSchemaRange::new(8, 9)),
            Some(9)
        );
    }

    #[test]
    fn disjoint_ranges_do_not_negotiate() {
        assert_eq!(
            negotiate_wire_schema(WireSchemaRange::new(8, 8), WireSchemaRange::new(9, 9)),
            None
        );
        let refusal =
            WireSchemaRefusal::new(WireSchemaRange::new(9, 10), WireSchemaRange::new(8, 8));
        assert_eq!(refusal.supported_min, 9);
        assert_eq!(refusal.supported_max, 10);
        assert_eq!(refusal.received_min, 8);
        assert_eq!(refusal.received_max, 8);
    }
}
