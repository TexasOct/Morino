//! Backend identity and capability advertisement.
//!
//! `octarium-api` owns these concepts but cannot serialize them (`NonZeroUsize`,
//! `Duration`), so the wire mirror lives here and each side maps explicitly.
//! Field names are the wire names; renaming one is a protocol change.
use serde::{Deserialize, Serialize};

use crate::handshake::Epoch;
/// Operation a daemon answers before any workspace is admitted.
pub const OPERATION_BACKEND_INFO: &str = "backend.info";
/// What a daemon is, for this service lifetime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BackendInfo {
    pub backend_id: String,
    pub epoch: Epoch,
    pub capabilities: Capabilities,
}
/// Which product areas this backend serves.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub sessions: bool,
    pub settings: bool,
    pub extensions: bool,
    pub files: bool,
    pub file_save: bool,
    pub workspace_registry: bool,
    pub request_capacity: u32,
    pub subscription_capacity: u32,
    pub lifetime: LifetimePolicy,
}
/// Retention timings, in milliseconds so a duration survives the wire.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LifetimePolicy {
    pub idle_grace_ms: u64,
    pub stop_timeout_ms: u64,
    pub settings_deadline_ms: u64,
    pub persistence_coalescing_ms: u64,
    pub finalization_deadline_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::{BackendInfo, Capabilities, LifetimePolicy, OPERATION_BACKEND_INFO};
    use crate::{
        codec::{decode, encode},
        frame::{ChannelId, FrameKind},
        handshake::Epoch,
        limits::Limits,
        operation::OperationName,
    };

    fn capabilities() -> Capabilities {
        Capabilities {
            sessions: true,
            settings: true,
            extensions: true,
            files: true,
            file_save: true,
            workspace_registry: true,
            request_capacity: 64,
            subscription_capacity: 32,
            lifetime: LifetimePolicy {
                idle_grace_ms: 5_000,
                stop_timeout_ms: 10_000,
                settings_deadline_ms: 30_000,
                persistence_coalescing_ms: 300,
                finalization_deadline_ms: 2_000,
            },
        }
    }

    #[test]
    fn backend_info_round_trips_as_a_result_payload() {
        let info = BackendInfo {
            backend_id: "local-7f3a".to_owned(),
            epoch: Epoch(u128::MAX),
            capabilities: capabilities(),
        };
        let frame = encode(
            FrameKind::Result,
            ChannelId::CONTROL,
            &info,
            &Limits::default(),
        )
        .expect("encode");
        let (header, decoded): (_, BackendInfo) =
            decode(&frame, &Limits::default()).expect("decode");
        assert_eq!(header.kind, FrameKind::Result);
        assert_eq!(decoded, info);
    }

    #[test]
    fn unknown_fields_are_tolerated_so_additions_do_not_break_a_peer() {
        let json = r#"{"backend_id":"b","epoch":"1","capabilities":{"sessions":false,"settings":false,"extensions":false,"files":false,"file_save":false,"workspace_registry":false,"request_capacity":1,"subscription_capacity":1,"lifetime":{"idle_grace_ms":0,"stop_timeout_ms":0,"settings_deadline_ms":0,"persistence_coalescing_ms":0,"finalization_deadline_ms":0},"future_field":null},"future_field":null}"#;
        let info: BackendInfo = serde_json::from_str(json).expect("unknown fields are tolerated");
        assert_eq!(info.backend_id, "b");
        assert_eq!(info.epoch, Epoch(1));
    }

    #[test]
    fn the_info_operation_is_a_valid_operation_name() {
        let name = OperationName::new(OPERATION_BACKEND_INFO).expect("valid name");
        assert_eq!(name.as_str(), "backend.info");
    }
}
