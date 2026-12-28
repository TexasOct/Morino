//! PTY control exchanges on the authenticated lane that owns the workspace lease.
use morino_api::{BackendError, ErrorCode, WorkspaceKey};
use morino_ui_core::ipc::request::{Receipt, RequestError, Requests};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    ids::WireWorkspaceKey,
    pty::{
        OPERATION_PTY_CLOSE, OPERATION_PTY_FOCUS, OPERATION_PTY_LIST, OPERATION_PTY_LOOKUP,
        OPERATION_PTY_MAPPING, OPERATION_PTY_OUTPUT_ATTACH,
        OPERATION_PTY_OUTPUT_ATTACH_WITH_STATUS, OPERATION_PTY_READ, OPERATION_PTY_RESIZE,
        OPERATION_PTY_STAGE_IMAGE, WirePtyAgent, WirePtyAgentKind, WirePtyFocus, WirePtyListReply,
        WirePtyListRequest, WirePtyLookup, WirePtyMapping, WirePtyOpen, WirePtyOutput,
        WirePtyOutputAttach, WirePtyOutputGrant, WirePtyRead, WirePtyResize, WirePtySize,
        WirePtyStageImage, WirePtyStagedImage, WirePtyTarget,
    },
};
use serde::Serialize;
use serde_json::Value;

pub fn stage_image(
    requests: &Requests,
    workspace: &WorkspaceKey,
    mime_type: &str,
    bytes: &[u8],
) -> Result<WirePtyStagedImage, RequestError> {
    use base64::Engine as _;
    requests.call(
        OPERATION_PTY_STAGE_IMAGE,
        encode(WirePtyStageImage {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
            mime_type: mime_type.to_owned(),
            bytes_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        })?,
    )
}

pub fn list(
    requests: &Requests,
    workspace: &WorkspaceKey,
) -> Result<WirePtyListReply, RequestError> {
    requests.call(
        OPERATION_PTY_LIST,
        encode(WirePtyListRequest {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
        })?,
    )
}

pub fn lookup(
    requests: &Requests,
    workspace: &WorkspaceKey,
    terminal: &str,
    agent: Option<WirePtyAgentKind>,
) -> Result<WirePtyMapping, RequestError> {
    requests.call(
        OPERATION_PTY_LOOKUP,
        encode(WirePtyLookup {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
            terminal: terminal.to_owned(),
            agent,
        })?,
    )
}

pub fn open(
    requests: &Requests,
    workspace: &WorkspaceKey,
    operation: &str,
    size: WirePtySize,
    terminal: Option<String>,
    agent: Option<WirePtyAgent>,
) -> Result<WirePtyMapping, RequestError> {
    requests.call(
        operation,
        encode(WirePtyOpen {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
            size,
            terminal,
            agent,
        })?,
    )
}

pub fn mapping(
    requests: &Requests,
    workspace: &WorkspaceKey,
    terminal: u64,
) -> Result<WirePtyMapping, RequestError> {
    requests.call(
        OPERATION_PTY_MAPPING,
        encode(WirePtyTarget {
            schema: WIRE_SCHEMA_VERSION,
            workspace: WireWorkspaceKey::from(workspace),
            terminal,
        })?,
    )
}

pub fn read(
    requests: &Requests,
    target: &WirePtyTarget,
    cursor: u64,
) -> Result<WirePtyOutput, RequestError> {
    requests.call(
        OPERATION_PTY_READ,
        encode(WirePtyRead {
            target: target.clone(),
            cursor,
        })?,
    )
}

fn attach_output(
    requests: &Requests,
    request: WirePtyOutputAttach,
) -> Result<WirePtyOutputGrant, RequestError> {
    let args = serde_json::to_value(request).map_err(|_| {
        RequestError::Operation(BackendError::new(
            ErrorCode::InvalidInput,
            "invalid PTY attach",
        ))
    })?;
    match requests.call(OPERATION_PTY_OUTPUT_ATTACH_WITH_STATUS, args.clone()) {
        Err(RequestError::Operation(error)) if error.code == ErrorCode::Unsupported => {
            requests.call(OPERATION_PTY_OUTPUT_ATTACH, args)
        }
        result => result,
    }
}

pub enum Control {
    Resize(WirePtySize),
    Focus(Option<WirePtySize>),
    Close,
}

impl Control {
    pub fn call(self, requests: &Requests, target: WirePtyTarget) -> Result<(), RequestError> {
        self.start(requests, target)?.wait(requests)
    }

    /// The caller can wait outside the blocking send pool using the same lane.
    pub fn start(
        self,
        requests: &Requests,
        target: WirePtyTarget,
    ) -> Result<Receipt, RequestError> {
        let (operation, args) = match self {
            Self::Resize(size) => (
                OPERATION_PTY_RESIZE,
                encode(WirePtyResize { target, size })?,
            ),
            Self::Focus(size) => (OPERATION_PTY_FOCUS, encode(WirePtyFocus { target, size })?),
            Self::Close => (OPERATION_PTY_CLOSE, encode(target)?),
        };
        let sequence = requests.reserve_request()?.sequence;
        requests.start_call_at(sequence, operation, args, None)
    }
}

fn encode(value: impl Serialize) -> Result<Value, RequestError> {
    serde_json::to_value(value).map_err(|error| {
        RequestError::Operation(BackendError::new(
            ErrorCode::InvalidInput,
            error.to_string(),
        ))
    })
}
pub mod output;
