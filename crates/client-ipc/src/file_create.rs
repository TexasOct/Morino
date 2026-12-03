//! One consuming Execute over the exact acquired lane; durable Inspect may use
//! a replacement control lane. Neither missing nor unknown permits a replay.
use std::sync::Arc;

use octarium_api::{
    BackendError, ErrorCode, ServiceId, WorkspaceKey,
    files::operations::{
        FileCreateKind, FileOperationAuthority, FileOperationId, FileOperationIntent,
        FileOperationRecord,
    },
};
use octarium_protocol::{RequestId, ServerIdentity};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireBootstrap,
    error::WireBackendError,
    files::create::{
        FEATURE_DIRECTORY_CREATE, FEATURE_FILE_CREATE, OPERATION_FILE_CREATE, WireFileCreateAction,
        WireFileCreateReply, WireFileCreateRequest, WireFileCreateScope, WireFileCreateValue,
    },
    ids::WireServiceId,
};

/// Physical control-lane bridge used only by file creation. Reservation and
/// exchange must never replace or reconnect the lane.
pub trait FileCreateLane {
    type Error: From<FileCreateError> + std::fmt::Display;

    fn server(&self) -> &ServerIdentity;
    fn reserve_request(&self) -> Result<RequestId, Self::Error>;
    fn exchange(
        &self,
        sequence: Option<u64>,
        operation: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, Self::Error>;
    fn busy_detail(error: &Self::Error) -> Option<&str>;
}

/// Errors produced by this typed adapter rather than the physical lane.
pub enum FileCreateError {
    Operation(BackendError),
    Decode(serde_json::Error),
    Unsupported(String),
    Closed(String),
}

fn exchange<L: FileCreateLane>(
    lane: &L,
    sequence: Option<u64>,
    arguments: serde_json::Value,
) -> Result<WireFileCreateReply, L::Error> {
    let reply = lane.exchange(sequence, OPERATION_FILE_CREATE, arguments)?;
    serde_json::from_value(reply).map_err(|error| FileCreateError::Decode(error).into())
}

fn operation_error(error: WireBackendError) -> FileCreateError {
    FileCreateError::Operation(error.to_api())
}

/// Receipt phase remains explicit inside Record; a valid Prepared/InFlight or
/// Unknown record is never promoted to a successful filesystem effect.
#[derive(Debug)]
pub enum FileCreateOutcome {
    Record(Box<FileOperationRecord>),
    Missing,
    Busy(String),
    Unknown(String),
}

/// Correlation only, not a grant or a permission to send Execute. Retain this
/// immutable intent before sending so an explicit Inspect can use it later.
#[derive(Clone, Debug)]
pub struct FileCreateOriginal {
    intent: FileOperationIntent,
}
impl FileCreateOriginal {
    pub fn from_intent(intent: FileOperationIntent) -> Result<Self, BackendError> {
        intent.validate()?;
        Ok(Self { intent })
    }
    pub fn intent(&self) -> &FileOperationIntent {
        &self.intent
    }
    /// Worker-only durable observation, independent of the original socket,
    /// epoch, workspace acquisition and current root. Never sends Execute.
    pub fn inspect_on<L: FileCreateLane>(&self, lane: &L) -> FileCreateOutcome {
        let result = (|| {
            if lane.server().backend_id != self.intent.key.backend.as_str() {
                return Err(FileCreateError::Closed(
                    "original file operation belongs to another backend".into(),
                )
                .into());
            }
            let arguments = serde_json::to_value(WireFileCreateRequest {
                schema: WIRE_SCHEMA_VERSION,
                action: WireFileCreateAction::Inspect {
                    key: (&self.intent.key).into(),
                },
            })
            .map_err(FileCreateError::Decode)?;
            exchange(lane, None, arguments)
        })();
        self.observe_reply::<L>(result, false)
    }
    fn observe_reply<L: FileCreateLane>(
        &self,
        result: Result<WireFileCreateReply, L::Error>,
        executed: bool,
    ) -> FileCreateOutcome {
        match result {
            Ok(reply) => {
                if let Err(error) = reply.validate() {
                    return FileCreateOutcome::Unknown(error.to_string());
                }
                match reply.value {
                    WireFileCreateValue::Original { key, record } if key.to_api().ok().as_ref() == Some(&self.intent.key) => match record {
                        Some(record) => match record.to_api() {
                            Ok(record) if record.intent == self.intent => FileCreateOutcome::Record(Box::new(record)),
                            _ => FileCreateOutcome::Unknown("original file receipt differs from the captured immutable intent".into()),
                        },
                        None if !executed => FileCreateOutcome::Missing,
                        None => FileCreateOutcome::Unknown("execute returned no original file receipt; inspect without replay".into()),
                    },
                    _ => FileCreateOutcome::Unknown("file reply names another original operation or reply kind".into()),
                }
            }
            // Even an Operation error can follow accepted custody (eg journal
            // write failure or retirement). Only a durable Refused record proves
            // the original's refusal; a transport/control error is not that proof.
            Err(error) => match L::busy_detail(&error) {
                Some(detail) => FileCreateOutcome::Busy(detail.to_owned()),
                None => FileCreateOutcome::Unknown(error.to_string()),
            },
        }
    }
}

/// Non-cloneable live capture, inseparable from its acquired origin/lane.
pub struct CapturedFileDirectory<L> {
    lane: Arc<L>,
    scope: WireFileCreateScope,
    grant: u64,
    authority: FileOperationAuthority,
    create_directory: bool,
}
impl<L: FileCreateLane> CapturedFileDirectory<L> {
    pub fn authority(&self) -> &FileOperationAuthority {
        &self.authority
    }
    /// Prepare freezes a caller-allocated operation ID, name and all target
    /// evidence without sending. Save `original()` before starting Execute.
    pub fn prepare(
        self,
        operation: FileOperationId,
        name: String,
    ) -> Result<PreparedFileCreate<L>, L::Error> {
        self.prepare_kind(operation, name, FileCreateKind::File)
    }

    pub fn prepare_kind(
        self,
        operation: FileOperationId,
        name: String,
        kind: FileCreateKind,
    ) -> Result<PreparedFileCreate<L>, L::Error> {
        if kind == FileCreateKind::Directory && !self.create_directory {
            return Err(FileCreateError::Operation(BackendError::new(
                ErrorCode::Unsupported,
                "The daemon does not support folder creation",
            ))
            .into());
        }
        let (_, workspace) = self.scope.to_api().map_err(operation_error)?;
        let intent = FileOperationIntent {
            key: octarium_api::files::operations::FileOperationKey {
                backend: workspace.backend,
                workspace: workspace.workspace,
                operation,
            },
            authority: self.authority,
            kind,
            name,
        };
        let original =
            FileCreateOriginal::from_intent(intent).map_err(FileCreateError::Operation)?;
        let request = WireFileCreateRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireFileCreateAction::Execute {
                scope: self.scope,
                grant: self.grant,
                intent: original.intent().into(),
            },
        };
        request.validate().map_err(operation_error)?;
        let arguments = serde_json::to_value(request).map_err(FileCreateError::Decode)?;
        let id = self.lane.reserve_request()?;
        Ok(PreparedFileCreate {
            lane: self.lane,
            id,
            original,
            arguments,
        })
    }
}

/// Intentionally not Clone. There is no replay/reconnect Execute method.
pub struct PreparedFileCreate<L> {
    lane: Arc<L>,
    id: RequestId,
    original: FileCreateOriginal,
    arguments: serde_json::Value,
}
impl<L: FileCreateLane> PreparedFileCreate<L> {
    pub fn id(&self) -> &RequestId {
        &self.id
    }
    pub fn original(&self) -> FileCreateOriginal {
        self.original.clone()
    }
    pub fn execute(self) -> FileCreateOutcome {
        let result = exchange(self.lane.as_ref(), Some(self.id.sequence), self.arguments);
        self.original.observe_reply::<L>(result, true)
    }
}

/// File creation on one acquired workspace and its exact physical lane.
pub struct FileCreateTarget<L> {
    lane: Arc<L>,
    workspace: WorkspaceKey,
    daemon: WireServiceId,
    create_file: bool,
    create_directory: bool,
}

impl<L> Clone for FileCreateTarget<L> {
    fn clone(&self) -> Self {
        Self {
            lane: self.lane.clone(),
            workspace: self.workspace.clone(),
            daemon: self.daemon.clone(),
            create_file: self.create_file,
            create_directory: self.create_directory,
        }
    }
}

impl<L: FileCreateLane> FileCreateTarget<L> {
    pub fn new(lane: Arc<L>, workspace: WorkspaceKey, bootstrap: &WireBootstrap) -> Self {
        let features = &bootstrap.capabilities.features;
        Self {
            lane,
            workspace,
            daemon: bootstrap.service.clone(),
            create_file: features
                .iter()
                .any(|feature| feature == FEATURE_FILE_CREATE),
            create_directory: features
                .iter()
                .any(|feature| feature == FEATURE_DIRECTORY_CREATE),
        }
    }

    pub fn supports_directory_create(&self) -> bool {
        self.create_file && self.create_directory
    }

    pub fn supports_file_create(&self) -> bool {
        self.create_file
            && self.daemon.to_api().is_ok_and(|daemon| {
                daemon.backend == self.workspace.backend
                    && daemon.backend.as_str() == self.lane.server().backend_id
                    && daemon.epoch == self.lane.server().epoch.0
            })
    }
    /// Background-only capture of one live directory. This never allocates an
    /// operation ID, writes an entry, or starts a replacement connection.
    pub fn capture_file_directory(
        &self,
        expected: &ServiceId,
        parent_relative: String,
    ) -> Result<CapturedFileDirectory<L>, L::Error> {
        if !self.supports_file_create() {
            return Err(FileCreateError::Unsupported(
                "this acquired daemon lane does not advertise exclusive file creation".into(),
            )
            .into());
        }
        if self.daemon.to_api().map_err(operation_error)? != *expected {
            return Err(FileCreateError::Closed(
                "captured file directory daemon was replaced".into(),
            )
            .into());
        }
        let scope = WireFileCreateScope {
            backend: expected.backend.as_str().into(),
            epoch: expected.epoch,
            workspace: self.workspace.workspace.as_str().into(),
        };
        let request = WireFileCreateRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireFileCreateAction::Capture {
                scope: scope.clone(),
                parent_relative,
            },
        };
        request.validate().map_err(operation_error)?;
        let arguments = serde_json::to_value(request).map_err(FileCreateError::Decode)?;
        let reply = exchange(self.lane.as_ref(), None, arguments)?;
        reply.validate().map_err(operation_error)?;
        match reply.value {
            WireFileCreateValue::Captured {
                scope: captured,
                grant,
                authority,
            } if captured == scope => Ok(CapturedFileDirectory {
                lane: self.lane.clone(),
                scope,
                grant,
                authority: authority.to_api().map_err(operation_error)?,
                create_directory: self.supports_directory_create(),
            }),
            _ => Err(FileCreateError::Closed(
                "directory capture reply differs from the original target".into(),
            )
            .into()),
        }
    }
}
