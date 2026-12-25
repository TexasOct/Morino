//! Wire version and ALPN identity for the framed connection.

/// Highest wire version this build speaks.
///
/// Version 6 adds streamed history pages. Version 5 makes Chunk envelopes binary. Version 4 added
/// dedicated bounded binary PTY output frames. Version 3 added
/// the payload-schema range; version 2 added `Chunk`. Peers upgrade together.
pub const PROTOCOL_VERSION: u16 = 6;

/// Lowest wire version this build still accepts.
pub const MIN_PROTOCOL_VERSION: u16 = 6;

/// TLS ALPN protocol identifier negotiated before the first frame.
pub const ALPN: &[u8] = b"morino";

/// Whether `received` falls inside the accepted version window.
///
/// This build accepts exactly version 6. Adding a frame kind or reinterpreting
/// a handshake field requires a version bump; an additive payload field does
/// not.
pub const fn compatible(received: u16) -> bool {
    received >= MIN_PROTOCOL_VERSION && received <= PROTOCOL_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previous_and_future_versions_are_refused() {
        assert!(!compatible(1));
        assert!(!compatible(2));
        assert!(!compatible(3));
        assert!(!compatible(4));
        assert!(!compatible(5));
        assert!(compatible(PROTOCOL_VERSION));
        assert!(!compatible(PROTOCOL_VERSION + 1));
    }

    #[test]
    fn alpn_identifies_the_business_protocol() {
        assert_eq!(ALPN, b"morino");
    }
}
