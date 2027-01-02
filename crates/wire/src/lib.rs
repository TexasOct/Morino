//! Typed business vocabulary shared by a Morino client and the local daemon.
//!
//! This crate is the versioned boundary between the process that owns the
//! backend and the process that presents it. It depends on `morino-api` only to
//! convert: nothing here re-exports a backend trait, a handle, a GPUI type or a
//! transport object.
//!
//! Rules:
//! - Every request, result and event is a tagged enum with owned data. Unknown tags fail
//!   deserialization instead of being ignored.
//! - No `Arc`, `Instant`, `SystemTime`, `PathBuf` or owner token crosses the boundary. Paths are
//!   [`crate::ids::WirePath`], tied to UTF-8 user-visible strings.
//! - Conversions into the API validate. Conversions out of the API are total.
//! - The payload schema travels on every request and on the bootstrap. A peer refuses a schema
//!   outside `MIN_WIRE_SCHEMA_VERSION..=WIRE_SCHEMA_VERSION` instead of guessing; `Hello`/`Ready`
//!   negotiate the highest common schema.
//!
//! The catalog is intentionally a closed list. Adding a variant to
//! `morino_api::Query`/`Command` does not add it here; the daemon refuses it as
//! unsupported until this crate and its conversions learn it.
//!
//! Consumers reach protocol types through their owning module. File creation
//! lives in [`files::create`], subagent observation in [`conversation::subagents`],
//! and workspace naming and provisioning in [`workspace`]. The crate root
//! contains the envelope and schema entry points, not a flat DTO vocabulary.

use serde::{Deserialize, Serialize};
pub mod catalog;
pub mod clock;
pub mod conversation;
pub mod error;
pub mod files;
pub mod git;
pub mod host_agents;
pub mod host_paths;
pub mod host_update;
pub mod ids;
pub mod lifecycle;
pub mod local_tls;
pub mod notifications;
pub mod observe;
pub mod pairing;
pub mod pty;
pub mod registry;
pub mod session;
pub mod surface;
pub mod workspace;

use error::{WireBackendError, WireErrorCode};

/// Lowest payload schema this build can decode.
///
/// Schema 32 adds optional P2 sync-resilience features (`client.presence`,
/// `LiveBaseline`, and `client_intent_id`). Schema 30/31 peers continue
/// negotiating cleanly and degrade to baseline behavior.
/// Schema 31 adds optional `outcome_preview` on `WireMemberSummary`; schema 30
/// peers continue negotiating cleanly and never receive that field.
/// Schema 20 additionally requires captured service/opening session rename fences,
/// exact workspace naming and file-create receipt contracts. Schema 19 carries service-persisted
/// read state and mark-read commands; schema 18 carries typed canonical entry classification with
/// history metadata; schema 17 added field-level conversation patches with an exact
/// timeline tail anchor. Earlier peers are refused rather than receiving
/// unnamed fields. Schema 27 delivers an active streaming draft as a bounded
/// UTF-8 suffix delta instead of a full draft replacement.
pub const MIN_WIRE_SCHEMA_VERSION: u32 = 30;

/// Highest payload schema this build can decode.
///
/// Version 32 adds optional P2 sync-resilience capabilities (`client.presence`,
/// `LiveBaseline`, and `client_intent_id`).
/// Version 31 adds optional `outcome_preview` to `WireMemberSummary`.
/// Version 21 streams count-bounded history pages without an object byte cap.
/// Version 20 adds the fenced pre-runtime session Agent switch.
/// Schema 25 adds exact detail publication stamps and read-only viewport verification.
/// Schema 24 replaces workspace-wide windowed reading with workspace controls.
/// Schema 23 adds work-completion facts independent of the reading window.
/// Schema 22 adds backend-wide member and exact session-detail streams.
/// Schema 21 added fenced workspace naming and Files operations.
/// Version 19 adds typed service-persisted session read state and its command.
/// Version 18 preserves typed canonical entry classification in entry metadata.
/// Version 17 patches conversation fields independently and lets the timeline
/// extend only the exactly delivered tail.
/// Version 15 adds explicit windowed subscriptions and history coverage.
/// Version 14 adds bounded read-only history page queries/results.
/// Version 13 separates settings, slash inventory and history event payloads.
/// v26 adds the strict source-bound SessionHistoryAround query.
/// v27 replaces the whole-draft streaming field with `WireStreamDelta` suffixes
/// whenever the exact active-stream identity and layout still hold.
pub const WIRE_SCHEMA_VERSION: u32 = 32;

/// First schema version supporting optional `outcome_preview` on `WireMemberSummary`.
pub const WIRE_SCHEMA_MEMBER_OUTCOME_PREVIEW: u32 = 31;

/// First schema version supporting P2 sync resilience (`client.presence`,
/// `LiveBaseline`, and `client_intent_id`).
pub const WIRE_SCHEMA_SYNC_P2: u32 = 32;

/// Whether this build accepts `schema` as a payload schema.
pub const fn schema_is_supported(schema: u32) -> bool {
    schema >= MIN_WIRE_SCHEMA_VERSION && schema <= WIRE_SCHEMA_VERSION
}

/// Refuse a schema outside this build's window before decoding the payload.
pub fn check_schema(schema: u32) -> Result<(), WireBackendError> {
    if schema_is_supported(schema) {
        Ok(())
    } else {
        Err(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!(
                "wire schema {schema} is not supported; this build speaks \
                 {MIN_WIRE_SCHEMA_VERSION}..={WIRE_SCHEMA_VERSION}"
            ),
        ))
    }
}

/// A request whose schema a peer must recognize before interpreting it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEnvelope<T> {
    pub schema: u32,
    pub request: T,
}

impl<T> WireEnvelope<T> {
    pub fn new(request: T) -> Self {
        Self {
            schema: WIRE_SCHEMA_VERSION,
            request,
        }
    }

    /// Refuse a schema this build does not speak before decoding the payload.
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::WireCapabilities;

    #[test]
    fn schema_window_accepts_its_bounds_and_refuses_adjacent() {
        assert!(schema_is_supported(MIN_WIRE_SCHEMA_VERSION));
        assert!(schema_is_supported(WIRE_SCHEMA_VERSION));
        assert!(!schema_is_supported(MIN_WIRE_SCHEMA_VERSION - 1));
        assert!(!schema_is_supported(WIRE_SCHEMA_VERSION + 1));

        assert!(check_schema(MIN_WIRE_SCHEMA_VERSION).is_ok());
        assert!(check_schema(WIRE_SCHEMA_VERSION).is_ok());
        assert_eq!(
            check_schema(WIRE_SCHEMA_VERSION + 1)
                .expect_err("future schema")
                .code,
            WireErrorCode::Unsupported
        );
    }

    #[test]
    fn schema_window_refuses_older_peers() {
        assert_eq!((MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION), (30, 32));
        for previous in [
            14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29,
        ] {
            assert_eq!(
                check_schema(previous).unwrap_err().code,
                WireErrorCode::Unsupported
            );
        }
        assert!(check_schema(30).is_ok());
        assert!(check_schema(31).is_ok());
        assert!(check_schema(32).is_ok());
    }

    #[test]
    fn capabilities_round_trip_the_schema_window() {
        let capabilities = WireCapabilities::catalog();
        assert_eq!(capabilities.wire_schema_min, MIN_WIRE_SCHEMA_VERSION);
        assert_eq!(capabilities.wire_schema_max, WIRE_SCHEMA_VERSION);

        let value = serde_json::to_value(&capabilities).expect("serialize capabilities");
        let decoded: WireCapabilities =
            serde_json::from_value(value).expect("deserialize capabilities");
        assert_eq!(decoded, capabilities);
    }

    #[test]
    fn client_presence_request_and_reply_round_trip() {
        use crate::lifecycle::{
            WireClientPresence, WireClientPresenceReply, WireClientPresenceRequest,
        };

        for presence in [
            WireClientPresence::Active,
            WireClientPresence::Background,
            WireClientPresence::Parked,
        ] {
            let req = WireClientPresenceRequest {
                schema: WIRE_SCHEMA_VERSION,
                presence,
            };
            req.check_schema().expect("schema valid");
            let json = serde_json::to_value(&req).expect("serialize");
            let decoded: WireClientPresenceRequest =
                serde_json::from_value(json).expect("deserialize");
            assert_eq!(decoded, req);

            let reply = WireClientPresenceReply {
                presence,
                coalesce_window_ms: 350,
            };
            let reply_json = serde_json::to_value(&reply).expect("serialize reply");
            let decoded_reply: WireClientPresenceReply =
                serde_json::from_value(reply_json).expect("deserialize reply");
            assert_eq!(decoded_reply, reply);
        }
    }
}
