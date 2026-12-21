//! Exclusive file-create vocabulary, separate from editor Save/Recreate.
//! Object evidence is correlation only; live directory grants stay in the daemon.
use octarium_api::{self as api, files::operations};
use octarium_domain::workspace::WorkspaceId;
use serde::{Deserialize, Serialize};

use crate::{
    check_schema,
    error::{WireBackendError, WireErrorCode},
};

pub const OPERATION_FILE_CREATE: &str = "files.create.v1";
pub const FEATURE_FILE_CREATE: &str = "files.create_file.v1";
pub const FEATURE_DIRECTORY_CREATE: &str = "files.create_directory.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileCreateScope {
    pub backend: String,
    #[serde(with = "crate::ids::u128_text")]
    pub epoch: u128,
    pub workspace: String,
}
impl WireFileCreateScope {
    pub fn to_api(&self) -> Result<(api::ServiceId, api::WorkspaceKey), WireBackendError> {
        if self.epoch == 0 {
            return Err(WireBackendError::invalid(
                "file create service epoch is zero",
            ));
        }
        let backend =
            api::BackendId::parse(self.backend.clone()).map_err(WireBackendError::invalid)?;
        let workspace = WorkspaceId::parse(&self.workspace)
            .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        Ok((
            api::ServiceId {
                backend: backend.clone(),
                epoch: self.epoch,
            },
            api::WorkspaceKey { backend, workspace },
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileOperationKey {
    pub backend: String,
    pub workspace: String,
    pub operation: String,
}
impl WireFileOperationKey {
    pub fn to_api(&self) -> Result<operations::FileOperationKey, WireBackendError> {
        Ok(operations::FileOperationKey {
            backend: api::BackendId::parse(self.backend.clone())
                .map_err(WireBackendError::invalid)?,
            workspace: WorkspaceId::parse(&self.workspace)
                .map_err(|error| WireBackendError::invalid(error.to_string()))?,
            operation: operations::FileOperationId::parse(self.operation.clone())
                .map_err(WireBackendError::invalid)?,
        })
    }
}
impl From<&operations::FileOperationKey> for WireFileOperationKey {
    fn from(value: &operations::FileOperationKey) -> Self {
        Self {
            backend: value.backend.as_str().into(),
            workspace: value.workspace.as_str().into(),
            operation: value.operation.as_str().into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireFileObjectIdentity {
    Unix { device: u64, inode: u64 },
    Windows { volume: u32, file_index: u64 },
}
impl From<operations::FileObjectIdentity> for WireFileObjectIdentity {
    fn from(value: operations::FileObjectIdentity) -> Self {
        match value {
            operations::FileObjectIdentity::Unix { device, inode } => Self::Unix { device, inode },
            operations::FileObjectIdentity::Windows { volume, file_index } => {
                Self::Windows { volume, file_index }
            }
        }
    }
}
impl From<WireFileObjectIdentity> for operations::FileObjectIdentity {
    fn from(value: WireFileObjectIdentity) -> Self {
        match value {
            WireFileObjectIdentity::Unix { device, inode } => Self::Unix { device, inode },
            WireFileObjectIdentity::Windows { volume, file_index } => {
                Self::Windows { volume, file_index }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileOperationAuthority {
    #[serde(with = "crate::ids::u128_text")]
    pub service_epoch: u128,
    pub root: WireFileObjectIdentity,
    pub parent: WireFileObjectIdentity,
    pub parent_relative: String,
}
impl WireFileOperationAuthority {
    pub fn to_api(&self) -> Result<operations::FileOperationAuthority, WireBackendError> {
        let value = self.decode();
        value
            .validate()
            .map_err(|error| WireBackendError::from(&error))?;
        Ok(value)
    }

    fn decode(&self) -> operations::FileOperationAuthority {
        operations::FileOperationAuthority {
            service_epoch: self.service_epoch,
            root: self.root.into(),
            parent: self.parent.into(),
            parent_relative: self.parent_relative.clone(),
        }
    }
}
impl From<&operations::FileOperationAuthority> for WireFileOperationAuthority {
    fn from(value: &operations::FileOperationAuthority) -> Self {
        Self {
            service_epoch: value.service_epoch,
            root: value.root.into(),
            parent: value.parent.into(),
            parent_relative: value.parent_relative.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireFileCreateKind {
    File,
    Directory,
}
impl From<operations::FileCreateKind> for WireFileCreateKind {
    fn from(value: operations::FileCreateKind) -> Self {
        match value {
            operations::FileCreateKind::File => Self::File,
            operations::FileCreateKind::Directory => Self::Directory,
        }
    }
}
impl From<WireFileCreateKind> for operations::FileCreateKind {
    fn from(value: WireFileCreateKind) -> Self {
        match value {
            WireFileCreateKind::File => Self::File,
            WireFileCreateKind::Directory => Self::Directory,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileOperationIntent {
    pub key: WireFileOperationKey,
    pub authority: WireFileOperationAuthority,
    pub kind: WireFileCreateKind,
    pub name: String,
}
impl WireFileOperationIntent {
    pub fn to_api(&self) -> Result<operations::FileOperationIntent, WireBackendError> {
        let value = self.decode()?;
        value
            .validate()
            .map_err(|error| WireBackendError::from(&error))?;
        Ok(value)
    }

    fn decode(&self) -> Result<operations::FileOperationIntent, WireBackendError> {
        Ok(operations::FileOperationIntent {
            key: self.key.to_api()?,
            authority: self.authority.decode(),
            kind: self.kind.into(),
            name: self.name.clone(),
        })
    }
}
impl From<&operations::FileOperationIntent> for WireFileOperationIntent {
    fn from(value: &operations::FileOperationIntent) -> Self {
        Self {
            key: (&value.key).into(),
            authority: (&value.authority).into(),
            kind: value.kind.into(),
            name: value.name.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireFileOperationRefusal {
    Collision,
    StaleAuthority,
    Unsupported,
    Denied,
    NoEffect,
}
impl From<operations::FileOperationRefusal> for WireFileOperationRefusal {
    fn from(value: operations::FileOperationRefusal) -> Self {
        match value {
            operations::FileOperationRefusal::Collision => Self::Collision,
            operations::FileOperationRefusal::StaleAuthority => Self::StaleAuthority,
            operations::FileOperationRefusal::Unsupported => Self::Unsupported,
            operations::FileOperationRefusal::Denied => Self::Denied,
            operations::FileOperationRefusal::NoEffect => Self::NoEffect,
        }
    }
}
impl From<WireFileOperationRefusal> for operations::FileOperationRefusal {
    fn from(value: WireFileOperationRefusal) -> Self {
        match value {
            WireFileOperationRefusal::Collision => Self::Collision,
            WireFileOperationRefusal::StaleAuthority => Self::StaleAuthority,
            WireFileOperationRefusal::Unsupported => Self::Unsupported,
            WireFileOperationRefusal::Denied => Self::Denied,
            WireFileOperationRefusal::NoEffect => Self::NoEffect,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireFileOperationStatus {
    Prepared,
    InFlight,
    Completed {
        entry: WireFileObjectIdentity,
    },
    Refused {
        reason: WireFileOperationRefusal,
        detail: String,
    },
    Unknown {
        detail: String,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileOperationRecord {
    pub intent: WireFileOperationIntent,
    pub revision: u64,
    pub status: WireFileOperationStatus,
}
impl WireFileOperationRecord {
    pub fn to_api(&self) -> Result<operations::FileOperationRecord, WireBackendError> {
        let status = match &self.status {
            WireFileOperationStatus::Prepared => operations::FileOperationStatus::Prepared,
            WireFileOperationStatus::InFlight => operations::FileOperationStatus::InFlight,
            WireFileOperationStatus::Completed { entry } => {
                operations::FileOperationStatus::Completed {
                    entry: (*entry).into(),
                }
            }
            WireFileOperationStatus::Refused { reason, detail } => {
                operations::FileOperationStatus::Refused {
                    reason: (*reason).into(),
                    detail: detail.clone(),
                }
            }
            WireFileOperationStatus::Unknown { detail } => {
                operations::FileOperationStatus::Unknown {
                    detail: detail.clone(),
                }
            }
        };
        let value = operations::FileOperationRecord {
            intent: self.intent.decode()?,
            revision: self.revision,
            status,
        };
        value
            .validate()
            .map_err(|error| WireBackendError::from(&error))?;
        Ok(value)
    }
}
impl From<&operations::FileOperationRecord> for WireFileOperationRecord {
    fn from(value: &operations::FileOperationRecord) -> Self {
        let status = match &value.status {
            operations::FileOperationStatus::Prepared => WireFileOperationStatus::Prepared,
            operations::FileOperationStatus::InFlight => WireFileOperationStatus::InFlight,
            operations::FileOperationStatus::Completed { entry } => {
                WireFileOperationStatus::Completed {
                    entry: (*entry).into(),
                }
            }
            operations::FileOperationStatus::Refused { reason, detail } => {
                WireFileOperationStatus::Refused {
                    reason: (*reason).into(),
                    detail: detail.clone(),
                }
            }
            operations::FileOperationStatus::Unknown { detail } => {
                WireFileOperationStatus::Unknown {
                    detail: detail.clone(),
                }
            }
        };
        Self {
            intent: (&value.intent).into(),
            revision: value.revision,
            status,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileCreateRequest {
    pub schema: u32,
    pub action: WireFileCreateAction,
}
impl WireFileCreateRequest {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)?;
        match &self.action {
            WireFileCreateAction::Capture {
                scope,
                parent_relative,
            } => {
                scope.to_api()?;
                if parent_relative.len() > 16 * 1024
                    || (!parent_relative.is_empty()
                        && !parent_relative.split('/').all(|part| {
                            !part.is_empty()
                                && part != "."
                                && part != ".."
                                && part.len() <= 255
                                && !part.chars().any(|ch| ch.is_control() || ch == '\\')
                        }))
                {
                    return Err(WireBackendError::invalid("invalid captured directory path"));
                }
            }
            WireFileCreateAction::Execute {
                scope,
                grant,
                intent,
            } => {
                let (_, workspace) = scope.to_api()?;
                let intent = intent.to_api()?;
                if *grant == 0
                    || intent.key.backend != workspace.backend
                    || intent.key.workspace != workspace.workspace
                    || intent.authority.service_epoch != scope.epoch
                {
                    return Err(WireBackendError::invalid(
                        "foreign file create intent or grant",
                    ));
                }
            }
            WireFileCreateAction::Inspect { key } => {
                key.to_api()?;
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireFileCreateAction {
    Capture {
        scope: WireFileCreateScope,
        parent_relative: String,
    },
    Execute {
        scope: WireFileCreateScope,
        grant: u64,
        intent: WireFileOperationIntent,
    },
    Inspect {
        key: WireFileOperationKey,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireFileCreateReply {
    pub schema: u32,
    pub value: WireFileCreateValue,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireFileCreateValue {
    Captured {
        scope: WireFileCreateScope,
        grant: u64,
        authority: WireFileOperationAuthority,
    },
    Original {
        key: WireFileOperationKey,
        record: Option<WireFileOperationRecord>,
    },
}
impl WireFileCreateReply {
    /// Structural validation is not target matching; callers also compare the
    /// full captured scope or immutable original intent before accepting it.
    pub fn validate(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)?;
        match &self.value {
            WireFileCreateValue::Captured {
                scope,
                grant,
                authority,
            } => {
                scope.to_api()?;
                authority.to_api()?;
                if *grant == 0 || scope.epoch != authority.service_epoch {
                    return Err(WireBackendError::invalid(
                        "inconsistent file directory capture",
                    ));
                }
            }
            WireFileCreateValue::Original { key, record } => {
                let key = key.to_api()?;
                if let Some(record) = record
                    && record.to_api()?.intent.key != key
                {
                    return Err(WireBackendError::new(
                        WireErrorCode::InvalidInput,
                        "foreign original file receipt",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn intent() -> operations::FileOperationIntent {
        operations::FileOperationIntent {
            key: operations::FileOperationKey {
                backend: api::BackendId::parse("file-create").unwrap(),
                workspace: WorkspaceId::new(),
                operation: operations::FileOperationId::parse("12".repeat(24)).unwrap(),
            },
            authority: operations::FileOperationAuthority {
                service_epoch: u64::MAX as u128 + 42,
                root: operations::FileObjectIdentity::Unix {
                    device: 1,
                    inode: 2,
                },
                parent: operations::FileObjectIdentity::Unix {
                    device: 1,
                    inode: 3,
                },
                parent_relative: "src".into(),
            },
            kind: operations::FileCreateKind::File,
            name: "new.rs".into(),
        }
    }
    fn scope(intent: &operations::FileOperationIntent) -> WireFileCreateScope {
        WireFileCreateScope {
            backend: intent.key.backend.as_str().into(),
            epoch: intent.authority.service_epoch,
            workspace: intent.key.workspace.as_str().into(),
        }
    }
    fn execute() -> WireFileCreateRequest {
        let intent = intent();
        WireFileCreateRequest {
            schema: crate::WIRE_SCHEMA_VERSION,
            action: WireFileCreateAction::Execute {
                scope: scope(&intent),
                grant: 9,
                intent: (&intent).into(),
            },
        }
    }

    #[test]
    fn strict_requests_round_trip_without_truncating_daemon_epochs() {
        let intent = intent();
        for action in [
            WireFileCreateAction::Capture {
                scope: scope(&intent),
                parent_relative: String::new(),
            },
            WireFileCreateAction::Execute {
                scope: scope(&intent),
                grant: 9,
                intent: (&intent).into(),
            },
            WireFileCreateAction::Inspect {
                key: (&intent.key).into(),
            },
        ] {
            let request = WireFileCreateRequest {
                schema: crate::WIRE_SCHEMA_VERSION,
                action,
            };
            request.validate().unwrap();
            let json = serde_json::to_value(&request).unwrap();
            if !matches!(request.action, WireFileCreateAction::Inspect { .. }) {
                assert_eq!(
                    json["action"]["scope"]["epoch"],
                    intent.authority.service_epoch.to_string()
                );
            }
            let decoded: WireFileCreateRequest = serde_json::from_value(json).unwrap();
            assert_eq!(decoded, request);
            decoded.validate().unwrap();
        }
        let wire = WireFileOperationIntent::from(&intent);
        assert_eq!(wire.to_api().unwrap(), intent);
    }

    #[test]
    fn malformed_or_foreign_requests_fail_before_backend_admission() {
        let good = serde_json::to_value(execute()).unwrap();
        for (path, value) in [
            ("/schema", json!(crate::WIRE_SCHEMA_VERSION + 1)),
            ("/action/grant", json!(0)),
            ("/action/scope/epoch", json!("0")),
            ("/action/scope/backend", json!("other")),
            (
                "/action/intent/key/workspace",
                json!(WorkspaceId::new().as_str()),
            ),
            ("/action/intent/key/operation", json!("12")),
            ("/action/intent/authority/service_epoch", json!("1")),
            (
                "/action/intent/authority/parent_relative",
                json!("../escape"),
            ),
            ("/action/intent/name", json!("../../escape")),
            ("/action/intent/name", json!("a".repeat(256))),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value;
            let decoded: WireFileCreateRequest = serde_json::from_value(bad).unwrap();
            assert!(decoded.validate().is_err(), "accepted {path}");
        }
        for parent in ["/absolute", "a//b", "a/../b", "a\\b", "a\0b", "a/", "."] {
            let capture = WireFileCreateRequest {
                schema: crate::WIRE_SCHEMA_VERSION,
                action: WireFileCreateAction::Capture {
                    scope: scope(&intent()),
                    parent_relative: parent.into(),
                },
            };
            assert!(capture.validate().is_err(), "accepted {parent:?}");
        }
    }

    #[test]
    fn unknown_nested_fields_tags_and_missing_epoch_are_not_defaulted() {
        let good = serde_json::to_value(execute()).unwrap();
        for path in [
            "",
            "/action",
            "/action/scope",
            "/action/intent",
            "/action/intent/key",
            "/action/intent/authority",
            "/action/intent/authority/root",
        ] {
            let mut bad = good.clone();
            bad.pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("future_authority".into(), json!(true));
            assert!(
                serde_json::from_value::<WireFileCreateRequest>(bad).is_err(),
                "ignored {path}"
            );
        }
        for (path, value) in [
            ("/action/kind", json!("save")),
            ("/action/scope/epoch", Value::Null),
            ("/action/intent/authority/root/platform", json!("path")),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(serde_json::from_value::<WireFileCreateRequest>(bad).is_err());
        }
    }

    #[test]
    fn nested_record_rejects_invalid_authority_and_intent_at_the_public_boundary() {
        let record = operations::FileOperationRecord {
            intent: intent(),
            revision: 1,
            status: operations::FileOperationStatus::Prepared,
        };
        let mut wire = WireFileOperationRecord::from(&record);
        wire.intent.authority.service_epoch = 0;
        wire.intent.name = "../invalid".into();
        let authority_error = wire.intent.authority.to_api().unwrap_err();
        assert_eq!(wire.intent.to_api().unwrap_err(), authority_error);
        assert_eq!(wire.to_api().unwrap_err(), authority_error);

        wire.intent.authority.service_epoch = record.intent.authority.service_epoch;
        assert_eq!(
            wire.to_api().unwrap_err(),
            wire.intent.to_api().unwrap_err()
        );
    }

    #[test]
    fn all_original_receipts_round_trip_and_validate_their_actual_phase_revision() {
        let intent = intent();
        let entry = operations::FileObjectIdentity::Unix {
            device: 1,
            inode: 4,
        };
        let mut statuses = vec![
            (1, operations::FileOperationStatus::Prepared),
            (2, operations::FileOperationStatus::InFlight),
            (3, operations::FileOperationStatus::Completed { entry }),
            (
                3,
                operations::FileOperationStatus::Unknown {
                    detail: "original receipt unavailable".into(),
                },
            ),
        ];
        for reason in [
            operations::FileOperationRefusal::Collision,
            operations::FileOperationRefusal::StaleAuthority,
            operations::FileOperationRefusal::Unsupported,
            operations::FileOperationRefusal::Denied,
            operations::FileOperationRefusal::NoEffect,
        ] {
            statuses.push((
                2,
                operations::FileOperationStatus::Refused {
                    reason,
                    detail: "no effect".into(),
                },
            ));
        }
        for (revision, status) in statuses {
            let record = operations::FileOperationRecord {
                intent: intent.clone(),
                revision,
                status,
            };
            let reply = WireFileCreateReply {
                schema: crate::WIRE_SCHEMA_VERSION,
                value: WireFileCreateValue::Original {
                    key: (&intent.key).into(),
                    record: Some((&record).into()),
                },
            };
            reply.validate().unwrap();
            let decoded: WireFileCreateReply =
                serde_json::from_value(serde_json::to_value(&reply).unwrap()).unwrap();
            assert_eq!(reply, decoded);
            let WireFileCreateValue::Original {
                record: Some(wire), ..
            } = decoded.value
            else {
                panic!("missing original");
            };
            assert_eq!(wire.to_api().unwrap(), record);
            let mut bad = wire;
            bad.revision = 0;
            assert!(bad.to_api().is_err());
        }
    }

    #[test]
    fn replies_preserve_missing_original_and_refuse_foreign_or_inconsistent_evidence() {
        let intent = intent();
        let missing = WireFileCreateReply {
            schema: crate::WIRE_SCHEMA_VERSION,
            value: WireFileCreateValue::Original {
                key: (&intent.key).into(),
                record: None,
            },
        };
        missing.validate().unwrap();
        let mut captured = WireFileCreateReply {
            schema: crate::WIRE_SCHEMA_VERSION,
            value: WireFileCreateValue::Captured {
                scope: scope(&intent),
                grant: 9,
                authority: (&intent.authority).into(),
            },
        };
        captured.validate().unwrap();
        if let WireFileCreateValue::Captured { authority, .. } = &mut captured.value {
            authority.service_epoch += 1;
        }
        assert!(captured.validate().is_err());
        let record = operations::FileOperationRecord {
            intent: intent.clone(),
            revision: 3,
            status: operations::FileOperationStatus::Completed {
                entry: intent.authority.parent,
            },
        };
        let foreign = operations::FileOperationKey {
            operation: operations::FileOperationId::generate().unwrap(),
            ..intent.key.clone()
        };
        let reply = WireFileCreateReply {
            schema: crate::WIRE_SCHEMA_VERSION,
            value: WireFileCreateValue::Original {
                key: (&foreign).into(),
                record: Some((&record).into()),
            },
        };
        assert!(reply.validate().is_err());
    }

    #[test]
    fn windows_object_identity_round_trips() {
        let native = operations::FileObjectIdentity::Windows {
            volume: 0x1234_5678,
            file_index: 0xfeed_face_cafe_babe,
        };
        let wire = WireFileObjectIdentity::from(native);
        let json = serde_json::to_value(wire).unwrap();
        assert_eq!(json["platform"], "windows");
        let decoded: WireFileObjectIdentity = serde_json::from_value(json).unwrap();
        assert_eq!(operations::FileObjectIdentity::from(decoded), native);
    }
}
