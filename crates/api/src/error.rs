use std::{
    error::Error,
    fmt::{Display, Formatter},
};

use octarium_domain::files::FileFingerprint;
use serde::{Deserialize, Serialize};

use crate::identity::ResourceKey;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ErrorCode {
    QueueFull,
    Closed,
    Busy,
    InvalidInput,
    Unsupported,
    WrongBackend,
    StaleService,
    StaleGeneration,
    StaleRevision,
    NotFound,
    /// Adapter-confirmed absence of the exact native session source.
    SourceMissing,
    Denied,
    NotOpen,
    NotRunning,
    Starting,
    Stopping,
    Backpressure,
    Cancelled,
    DeadlineExceeded,
    Rejected,
    ReadFailed,
    WriteFailed,
    SynchronizationFailed,
    UnknownOutcome,
    ExpiredExtension,
    Conflict,
    ChangedDuringOperation,
    PartialTeardown,
    WorkerFailed,
    /// The saved-history view is no longer valid. Open a fresh tail.
    HistoryResetRequired,
    UnsupportedEncoding,
    Binary,
    Oversized,
    TooManyLines,
    NotRegularFile,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileConflict {
    pub expected: FileFingerprint,
    pub actual: FileFingerprint,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum LimitUnit {
    Bytes,
    LogicalLines,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LimitExceeded {
    pub actual: u64,
    pub limit: u64,
    pub unit: LimitUnit,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BackendError {
    pub code: ErrorCode,
    pub resource: Option<Box<ResourceKey>>,
    /// Verbatim diagnostic; clients choose localized application labels by code.
    pub detail: String,
    pub conflict: Option<Box<FileConflict>>,
    pub limit: Option<Box<LimitExceeded>>,
}
impl BackendError {
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            resource: None,
            detail: detail.into(),
            conflict: None,
            limit: None,
        }
    }
}
impl Display for BackendError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.detail)
    }
}
impl Error for BackendError {}
