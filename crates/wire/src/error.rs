//! Structured backend failures on the wire.
//!
//! The code enum mirrors `octarium_api::ErrorCode`, with `StaleEpoch` added for a
//! request addressed to another daemon epoch; it maps to `StaleService` in the
//! API. A client branches on the code, never on the detail string.

use std::{
    error::Error,
    fmt::{Display, Formatter},
};

use octarium_api::{
    BackendError, ErrorCode,
    error::{LimitExceeded, LimitUnit},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{files::WireFileConflict, ids::WireResourceKey};

/// Every code the daemon can report. One spelling per concept, stable strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireErrorCode {
    QueueFull,
    Closed,
    Busy,
    InvalidInput,
    Unsupported,
    WrongBackend,
    StaleService,
    /// The request named another daemon epoch than the one now serving.
    StaleEpoch,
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
    /// A one-time capability was returned only to the original request.
    ResultNotRetained,
    ExpiredExtension,
    Conflict,
    ChangedDuringOperation,
    PartialTeardown,
    WorkerFailed,
    HistoryResetRequired,
    UnsupportedEncoding,
    Binary,
    Oversized,
    TooManyLines,
    NotRegularFile,
}

impl WireErrorCode {
    /// Parse a stable wire spelling. Unknown codes are not guessed.
    pub fn from_name(name: &str) -> Option<Self> {
        serde_json::from_value(Value::String(name.to_owned())).ok()
    }
}

impl From<ErrorCode> for WireErrorCode {
    fn from(value: ErrorCode) -> Self {
        match value {
            ErrorCode::QueueFull => Self::QueueFull,
            ErrorCode::Closed => Self::Closed,
            ErrorCode::Busy => Self::Busy,
            ErrorCode::InvalidInput => Self::InvalidInput,
            ErrorCode::Unsupported => Self::Unsupported,
            ErrorCode::WrongBackend => Self::WrongBackend,
            ErrorCode::StaleService => Self::StaleService,
            ErrorCode::StaleGeneration => Self::StaleGeneration,
            ErrorCode::StaleRevision => Self::StaleRevision,
            ErrorCode::NotFound => Self::NotFound,
            ErrorCode::SourceMissing => Self::SourceMissing,
            ErrorCode::Denied => Self::Denied,
            ErrorCode::NotOpen => Self::NotOpen,
            ErrorCode::NotRunning => Self::NotRunning,
            ErrorCode::Starting => Self::Starting,
            ErrorCode::Stopping => Self::Stopping,
            ErrorCode::Backpressure => Self::Backpressure,
            ErrorCode::Cancelled => Self::Cancelled,
            ErrorCode::DeadlineExceeded => Self::DeadlineExceeded,
            ErrorCode::Rejected => Self::Rejected,
            ErrorCode::ReadFailed => Self::ReadFailed,
            ErrorCode::HistoryResetRequired => Self::HistoryResetRequired,
            ErrorCode::WriteFailed => Self::WriteFailed,
            ErrorCode::SynchronizationFailed => Self::SynchronizationFailed,
            ErrorCode::UnknownOutcome => Self::UnknownOutcome,
            ErrorCode::ExpiredExtension => Self::ExpiredExtension,
            ErrorCode::Conflict => Self::Conflict,
            ErrorCode::ChangedDuringOperation => Self::ChangedDuringOperation,
            ErrorCode::PartialTeardown => Self::PartialTeardown,
            ErrorCode::WorkerFailed => Self::WorkerFailed,
            ErrorCode::UnsupportedEncoding => Self::UnsupportedEncoding,
            ErrorCode::Binary => Self::Binary,
            ErrorCode::Oversized => Self::Oversized,
            ErrorCode::TooManyLines => Self::TooManyLines,
            ErrorCode::NotRegularFile => Self::NotRegularFile,
        }
    }
}

impl From<WireErrorCode> for ErrorCode {
    fn from(value: WireErrorCode) -> Self {
        match value {
            WireErrorCode::QueueFull => Self::QueueFull,
            WireErrorCode::Closed => Self::Closed,
            WireErrorCode::Busy => Self::Busy,
            WireErrorCode::InvalidInput => Self::InvalidInput,
            WireErrorCode::Unsupported => Self::Unsupported,
            WireErrorCode::WrongBackend => Self::WrongBackend,
            WireErrorCode::StaleService => Self::StaleService,
            WireErrorCode::StaleEpoch => Self::StaleService,
            WireErrorCode::StaleGeneration => Self::StaleGeneration,
            WireErrorCode::StaleRevision => Self::StaleRevision,
            WireErrorCode::NotFound => Self::NotFound,
            WireErrorCode::SourceMissing => Self::SourceMissing,
            WireErrorCode::Denied => Self::Denied,
            WireErrorCode::NotOpen => Self::NotOpen,
            WireErrorCode::NotRunning => Self::NotRunning,
            WireErrorCode::Starting => Self::Starting,
            WireErrorCode::Stopping => Self::Stopping,
            WireErrorCode::Backpressure => Self::Backpressure,
            WireErrorCode::Cancelled => Self::Cancelled,
            WireErrorCode::DeadlineExceeded => Self::DeadlineExceeded,
            WireErrorCode::Rejected => Self::Rejected,
            WireErrorCode::ReadFailed => Self::ReadFailed,
            WireErrorCode::HistoryResetRequired => Self::HistoryResetRequired,
            WireErrorCode::WriteFailed => Self::WriteFailed,
            WireErrorCode::SynchronizationFailed => Self::SynchronizationFailed,
            WireErrorCode::UnknownOutcome => Self::UnknownOutcome,
            WireErrorCode::ResultNotRetained => Self::Unsupported,
            WireErrorCode::ExpiredExtension => Self::ExpiredExtension,
            WireErrorCode::Conflict => Self::Conflict,
            WireErrorCode::ChangedDuringOperation => Self::ChangedDuringOperation,
            WireErrorCode::PartialTeardown => Self::PartialTeardown,
            WireErrorCode::WorkerFailed => Self::WorkerFailed,
            WireErrorCode::UnsupportedEncoding => Self::UnsupportedEncoding,
            WireErrorCode::Binary => Self::Binary,
            WireErrorCode::Oversized => Self::Oversized,
            WireErrorCode::TooManyLines => Self::TooManyLines,
            WireErrorCode::NotRegularFile => Self::NotRegularFile,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireLimitUnit {
    Bytes,
    LogicalLines,
}

impl From<LimitUnit> for WireLimitUnit {
    fn from(value: LimitUnit) -> Self {
        match value {
            LimitUnit::Bytes => Self::Bytes,
            LimitUnit::LogicalLines => Self::LogicalLines,
        }
    }
}

impl From<WireLimitUnit> for LimitUnit {
    fn from(value: WireLimitUnit) -> Self {
        match value {
            WireLimitUnit::Bytes => Self::Bytes,
            WireLimitUnit::LogicalLines => Self::LogicalLines,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireLimit {
    pub actual: u64,
    pub limit: u64,
    pub unit: WireLimitUnit,
}

/// One failure, complete enough that a client does not need the daemon's logs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireBackendError {
    pub code: WireErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<Box<WireResourceKey>>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Box<WireFileConflict>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<Box<WireLimit>>,
}

impl WireBackendError {
    pub fn new(code: WireErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            resource: None,
            detail: detail.into(),
            conflict: None,
            limit: None,
        }
    }

    pub fn invalid(detail: impl Into<String>) -> Self {
        Self::new(WireErrorCode::InvalidInput, detail)
    }

    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self::new(WireErrorCode::Unsupported, detail)
    }

    pub fn to_api(&self) -> BackendError {
        BackendError {
            code: self.code.into(),
            resource: self
                .resource
                .as_ref()
                .and_then(|resource| resource.to_api().ok())
                .map(Box::new),
            detail: self.detail.clone(),
            conflict: self
                .conflict
                .as_deref()
                .map(|conflict| Box::new(conflict.to_api())),
            limit: self.limit.as_deref().map(|limit| {
                Box::new(LimitExceeded {
                    actual: limit.actual,
                    limit: limit.limit,
                    unit: limit.unit.into(),
                })
            }),
        }
    }
}

impl From<&BackendError> for WireBackendError {
    fn from(value: &BackendError) -> Self {
        Self {
            code: value.code.into(),
            resource: value
                .resource
                .as_deref()
                .map(|resource| Box::new(WireResourceKey::from(resource))),
            detail: value.detail.clone(),
            conflict: value
                .conflict
                .as_deref()
                .map(|conflict| Box::new(WireFileConflict::from(conflict))),
            limit: value.limit.as_deref().map(|limit| {
                Box::new(WireLimit {
                    actual: limit.actual,
                    limit: limit.limit,
                    unit: limit.unit.into(),
                })
            }),
        }
    }
}

impl Display for WireBackendError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}: {}", self.code, self.detail)
    }
}

impl Error for WireBackendError {}
