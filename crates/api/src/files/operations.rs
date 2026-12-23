//! Durable original-operation facts, not directory grants or execution authority.
//! The daemon must separately retain and revalidate live no-follow directory
//! handles. Serialized object evidence must never recreate those grants.
use octarium_domain::workspace::WorkspaceId;
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{
    error::{BackendError, ErrorCode},
    identity::BackendId,
};

/// Observation of an original operation; none permits a replay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileCreateObservation {
    Record { record: Box<FileOperationRecord> },
    Missing,
    Busy { detail: String },
    Unknown { detail: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize)]
#[serde(transparent)]
pub struct FileOperationId(String);
impl FileOperationId {
    /// Allocate once before admission; every recovery uses this same identity.
    pub fn generate() -> Result<Self, BackendError> {
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|error| {
            BackendError::new(
                ErrorCode::WorkerFailed,
                format!("file operation identity: {error}"),
            )
        })?;
        Ok(Self(
            bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        ))
    }
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.len() != 48
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("invalid file operation identity");
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for FileOperationId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}

/// Backend-wide authenticated namespace. A random operation ID is not a distinct
/// client principal; the current daemon authenticates shared-token possession.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileOperationKey {
    pub backend: BackendId,
    pub workspace: WorkspaceId,
    pub operation: FileOperationId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "platform", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileObjectIdentity {
    Unix { device: u64, inode: u64 },
    Windows { volume: u32, file_index: u64 },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileOperationAuthority {
    /// Epoch of the daemon that captured the original live directory grant.
    #[serde(with = "super::epoch")]
    pub service_epoch: u128,
    pub root: FileObjectIdentity,
    pub parent: FileObjectIdentity,
    /// Empty denotes root; otherwise normalized slash-separated components.
    /// This is audit/correlation evidence, never a path-opening permission.
    pub parent_relative: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileCreateKind {
    File,
    Directory,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileOperationIntent {
    pub key: FileOperationKey,
    pub authority: FileOperationAuthority,
    pub kind: FileCreateKind,
    pub name: String,
}
impl FileOperationAuthority {
    pub fn validate(&self) -> Result<(), BackendError> {
        let parent = &self.parent_relative;
        if self.service_epoch == 0
            || parent.len() > 16 * 1024
            || (!parent.is_empty() && !parent.split('/').all(valid_component))
        {
            return Err(invalid("invalid file operation authority"));
        }
        Ok(())
    }
}
impl FileOperationIntent {
    pub fn validate(&self) -> Result<(), BackendError> {
        self.authority.validate()?;
        if !valid_component(&self.name) {
            return Err(invalid("invalid file operation intent"));
        }
        Ok(())
    }
}
fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value.len() <= 255
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch == '/' || ch == '\\')
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOperationRefusal {
    Collision,
    StaleAuthority,
    Unsupported,
    Denied,
    /// Only when the effect owner positively knows no entry was created.
    NoEffect,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileOperationStatus {
    Prepared,
    InFlight,
    Completed {
        entry: FileObjectIdentity,
    },
    Refused {
        reason: FileOperationRefusal,
        detail: String,
    },
    Unknown {
        detail: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileOperationRecord {
    pub intent: FileOperationIntent,
    pub revision: u64,
    pub status: FileOperationStatus,
}
impl FileOperationRecord {
    pub fn validate(&self) -> Result<(), BackendError> {
        self.intent.validate()?;
        let valid_revision = match &self.status {
            FileOperationStatus::Prepared => self.revision == 1,
            FileOperationStatus::InFlight => self.revision == 2,
            FileOperationStatus::Completed { .. } | FileOperationStatus::Unknown { .. } => {
                self.revision == 3
            }
            FileOperationStatus::Refused { .. } => self.revision == 2 || self.revision == 3,
        };
        let detail = match &self.status {
            FileOperationStatus::Refused { detail, .. }
            | FileOperationStatus::Unknown { detail } => Some(detail),
            _ => None,
        };
        if !valid_revision || detail.is_some_and(|value| value.is_empty() || value.len() > 4096) {
            return Err(invalid("invalid file operation receipt"));
        }
        Ok(())
    }
}
fn invalid(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::InvalidInput, detail)
}
