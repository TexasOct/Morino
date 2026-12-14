//! Typed exchanges and receipt correlation for durable provisioning.
mod receipts;

pub use receipts::{
    ExecutionOriginal, ReceiptError, ReservationOriginal, WorkspaceExecutionOutcome,
    WorkspaceNativeAcceptance, WorkspaceProvisioningOutcome, WorkspaceReservation, draft_execution,
};

use std::{marker::PhantomData, sync::Arc};

use octarium_api::ServiceId;
use octarium_protocol::RequestId;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireBootstrap,
    workspace::provisioning::{
        FEATURE_WORKSPACE_EXECUTION, FEATURE_WORKSPACE_IMAGE_EXECUTION,
        OPERATION_WORKSPACE_EXECUTION, OPERATION_WORKSPACE_IMAGE_EXECUTION,
        OPERATION_WORKSPACE_PROVISIONING, WireWorkspaceExecutionAction,
        WireWorkspaceExecutionReply, WireWorkspaceExecutionRequest,
        WireWorkspaceProvisioningAction, WireWorkspaceProvisioningReply,
        WireWorkspaceProvisioningRequest, WireWorkspaceReservationOriginal,
        WireWorkspaceReservationRecord,
    },
};

use octarium_ui_core::ipc::request::{RequestError, Requests};

pub struct Reserve(WireWorkspaceProvisioningRequest);

impl Reserve {
    pub fn new(
        expected: &ServiceId,
        original: WireWorkspaceReservationOriginal,
    ) -> Result<Self, RequestError> {
        let request = WireWorkspaceProvisioningRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceProvisioningAction::Reserve {
                expected_service: expected.into(),
                intent: Box::new(original.intent),
                workspace: original.workspace,
                session: original.session,
            },
        };
        request
            .validate()
            .map_err(|error| RequestError::Operation(error.to_api()))?;
        Ok(Self(request))
    }

    pub fn bind(
        self,
        lane: Arc<Requests>,
    ) -> Result<Prepared<WireWorkspaceProvisioningReply>, RequestError> {
        Prepared::new(
            lane,
            OPERATION_WORKSPACE_PROVISIONING,
            serde_json::to_value(self.0)?,
        )
    }
}

pub fn inspect_reservation(
    lane: &Requests,
    expected: &ServiceId,
    operation: String,
) -> Result<WireWorkspaceProvisioningReply, RequestError> {
    lane.call(
        OPERATION_WORKSPACE_PROVISIONING,
        serde_json::to_value(WireWorkspaceProvisioningRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceProvisioningAction::Inspect {
                expected_service: expected.into(),
                operation,
            },
        })?,
    )
}

pub struct Execute {
    request: WireWorkspaceExecutionRequest,
    image: bool,
}

impl Execute {
    pub fn new(
        expected: &ServiceId,
        record: WireWorkspaceReservationRecord,
        image: bool,
    ) -> Result<Self, RequestError> {
        let request = WireWorkspaceExecutionRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceExecutionAction::Execute {
                expected_service: expected.into(),
                record: Box::new(record),
            },
        };
        request
            .validate()
            .map_err(|error| RequestError::Operation(error.to_api()))?;
        Ok(Self { request, image })
    }

    pub fn bind(
        self,
        lane: Arc<Requests>,
        expected: &ServiceId,
    ) -> Result<Prepared<WireWorkspaceExecutionReply>, RequestError> {
        let bootstrap: WireBootstrap = octarium_ui_core::ipc::bootstrap::read(&lane)?;
        if bootstrap
            .service
            .to_api()
            .map_err(|error| RequestError::Operation(error.to_api()))?
            != *expected
            || bootstrap.capabilities.backend.value != expected.backend.as_str()
            || bootstrap.capabilities.epoch != expected.epoch
        {
            return Err(RequestError::Closed(
                "the execution capability belongs to another service".into(),
            ));
        }
        let feature = if self.image {
            FEATURE_WORKSPACE_IMAGE_EXECUTION
        } else {
            FEATURE_WORKSPACE_EXECUTION
        };
        if !bootstrap
            .capabilities
            .features
            .iter()
            .any(|candidate| candidate == feature)
        {
            return Err(RequestError::Unsupported(
                "this daemon does not advertise the required reserved Pi input route".into(),
            ));
        }
        let operation = if self.image {
            OPERATION_WORKSPACE_IMAGE_EXECUTION
        } else {
            OPERATION_WORKSPACE_EXECUTION
        };
        Prepared::new(lane, operation, serde_json::to_value(self.request)?)
    }
}

/// One consuming send with a sequence allocated on the captured lane.
pub struct Prepared<R> {
    lane: Arc<Requests>,
    id: RequestId,
    operation: &'static str,
    arguments: serde_json::Value,
    reply: PhantomData<fn() -> R>,
}

impl<R: serde::de::DeserializeOwned> Prepared<R> {
    fn new(
        lane: Arc<Requests>,
        operation: &'static str,
        arguments: serde_json::Value,
    ) -> Result<Self, RequestError> {
        let id = lane.reserve_request()?;
        Ok(Self {
            lane,
            id,
            operation,
            arguments,
            reply: PhantomData,
        })
    }

    pub fn id(&self) -> &RequestId {
        &self.id
    }

    pub fn send(self) -> Result<R, RequestError> {
        self.lane
            .start_call_at(self.id.sequence, self.operation, self.arguments, None)?
            .wait(&self.lane)
    }
}

pub fn inspect_execution(
    lane: &Requests,
    expected: &ServiceId,
    operation: String,
) -> Result<WireWorkspaceExecutionReply, RequestError> {
    let request = WireWorkspaceExecutionRequest {
        schema: WIRE_SCHEMA_VERSION,
        action: WireWorkspaceExecutionAction::Inspect {
            expected_service: expected.into(),
            operation,
        },
    };
    request
        .validate()
        .map_err(|error| RequestError::Operation(error.to_api()))?;
    lane.call(
        OPERATION_WORKSPACE_EXECUTION,
        serde_json::to_value(request)?,
    )
}
