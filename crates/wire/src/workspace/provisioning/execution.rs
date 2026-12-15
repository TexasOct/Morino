//! One-attempt execution observation. Accepted carries historical native evidence,
//! never a current lease, durable draft handoff or permission to repeat an operation.
use octarium_api::workspace::drafts;
use serde::{Deserialize, Serialize};

use super::WireWorkspaceReservationRecord;
use crate::{check_schema, error::WireBackendError, ids::WireServiceId};

pub const OPERATION_WORKSPACE_EXECUTION: &str = "workspace.provisioning.execute.v1";
pub const FEATURE_WORKSPACE_EXECUTION: &str = "workspace.provisioning.execute_pi_text.v1";
pub const OPERATION_WORKSPACE_IMAGE_EXECUTION: &str = "workspace.provisioning.execute_images.v1";
pub const FEATURE_WORKSPACE_IMAGE_EXECUTION: &str = "workspace.provisioning.execute_pi_images.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireWorkspaceExecutionAction {
    Execute {
        expected_service: WireServiceId,
        record: Box<WireWorkspaceReservationRecord>,
    },
    Inspect {
        expected_service: WireServiceId,
        operation: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceExecutionRequest {
    pub schema: u32,
    pub action: WireWorkspaceExecutionAction,
}
impl WireWorkspaceExecutionRequest {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)?;
        let service = match &self.action {
            WireWorkspaceExecutionAction::Execute {
                expected_service,
                record,
            } => {
                record.validate()?;
                let service = expected_service.to_api()?;
                if record.original.intent.target.backend != service.backend.as_str() {
                    return Err(WireBackendError::invalid("execution backend differs"));
                }
                service
            }
            WireWorkspaceExecutionAction::Inspect {
                expected_service,
                operation,
            } => {
                drafts::WorkspaceProvisioningId::parse(operation.clone())
                    .map_err(WireBackendError::invalid)?;
                expected_service.to_api()?
            }
        };
        if service.epoch == 0 {
            return Err(WireBackendError::invalid("execution service epoch is zero"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{record, service},
        *,
    };
    use crate::WIRE_SCHEMA_VERSION;

    fn execute() -> WireWorkspaceExecutionRequest {
        WireWorkspaceExecutionRequest {
            schema: WIRE_SCHEMA_VERSION,
            action: WireWorkspaceExecutionAction::Execute {
                expected_service: service(1),
                record: Box::new(record()),
            },
        }
    }

    #[test]
    fn execution_request_roundtrips_exact_original_and_refuses_ambiguous_authority() {
        let request = execute();
        request.validate().unwrap();
        let value = serde_json::to_value(&request).unwrap();
        let decoded: WireWorkspaceExecutionRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(decoded, request);
        for pointer in [
            "",
            "/action",
            "/action/record",
            "/action/record/original/intent/target",
        ] {
            let mut extra = value.clone();
            extra
                .pointer_mut(pointer)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("unclaimed".into(), serde_json::json!(true));
            assert!(serde_json::from_value::<WireWorkspaceExecutionRequest>(extra).is_err());
        }
        let mut zero = request.clone();
        let WireWorkspaceExecutionAction::Execute {
            expected_service, ..
        } = &mut zero.action
        else {
            unreachable!()
        };
        expected_service.epoch = 0;
        assert!(zero.validate().is_err());
        let mut foreign = request;
        let WireWorkspaceExecutionAction::Execute {
            expected_service, ..
        } = &mut foreign.action
        else {
            unreachable!()
        };
        expected_service.backend.value = "different".into();
        assert!(foreign.validate().is_err());
        let mut old = execute();
        old.schema = WIRE_SCHEMA_VERSION - 1;
        assert!(old.validate().is_err());
    }

    #[test]
    fn execution_reply_requires_original_coverage_and_exact_acceptance_correlation() {
        let record = record();
        let reply = WireWorkspaceExecutionReply {
            schema: WIRE_SCHEMA_VERSION,
            operation: record.original.intent.operation.clone(),
            execution: WireWorkspaceExecutionState::AcceptedInProcess {
                service: service(7),
                generation: 3,
                opening_incarnation: 9,
                request_id: "native-request".into(),
                dispatch_revision: record.revision + 1,
            },
            record: Some(record),
        };
        reply.validate().unwrap();
        assert_eq!(
            serde_json::from_value::<WireWorkspaceExecutionReply>(
                serde_json::to_value(&reply).unwrap()
            )
            .unwrap(),
            reply
        );
        for field in [
            "generation",
            "opening",
            "request",
            "control",
            "revision",
            "service",
            "backend",
        ] {
            let mut invalid = reply.clone();
            let WireWorkspaceExecutionState::AcceptedInProcess {
                service,
                generation,
                opening_incarnation,
                request_id,
                dispatch_revision,
            } = &mut invalid.execution
            else {
                unreachable!()
            };
            match field {
                "generation" => *generation = 0,
                "opening" => *opening_incarnation = 0,
                "request" => request_id.clear(),
                "control" => *request_id = "native\nrequest".into(),
                "revision" => *dispatch_revision = invalid.record.as_ref().unwrap().revision,
                "service" => service.epoch = 0,
                "backend" => service.backend.value = "foreign".into(),
                _ => unreachable!(),
            }
            assert!(
                invalid.validate().is_err(),
                "accepted {field} must correlate"
            );
        }
        let mut missing = reply.clone();
        missing.record = None;
        assert!(missing.validate().is_err());
        missing.execution = WireWorkspaceExecutionState::Missing;
        missing.validate().unwrap();
        let mut extra = reply.clone();
        extra.execution = WireWorkspaceExecutionState::Missing;
        assert!(extra.validate().is_err());
        let mut changed = reply;
        changed.operation = "f".repeat(48);
        assert!(changed.validate().is_err());
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireWorkspaceExecutionState {
    Missing,
    /// A reservation exists but this observer sees no dispatch marker. This is
    /// observation only, not proof that an uncertain previous write had no effect.
    Reserved,
    Pending,
    /// Legacy v1 tag for historical native acceptance. The daemon persists it
    /// before success and may recover it after restart; identities are not a
    /// current runtime lease, task completion or draft-settlement proof.
    AcceptedInProcess {
        service: WireServiceId,
        generation: u64,
        opening_incarnation: u64,
        request_id: String,
        dispatch_revision: u64,
    },
    Unknown {
        error: crate::error::WireBackendError,
    },
    Refused {
        error: crate::error::WireBackendError,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceExecutionReply {
    pub schema: u32,
    pub operation: String,
    pub record: Option<WireWorkspaceReservationRecord>,
    pub execution: WireWorkspaceExecutionState,
}
impl WireWorkspaceExecutionReply {
    pub fn validate(&self) -> Result<(), WireBackendError> {
        check_schema(self.schema)?;
        drafts::WorkspaceProvisioningId::parse(self.operation.clone())
            .map_err(WireBackendError::invalid)?;
        if let Some(record) = &self.record {
            record.validate()?;
            if record.original.intent.operation != self.operation {
                return Err(WireBackendError::invalid(
                    "execution reply names a different operation",
                ));
            }
        }
        if matches!(self.execution, WireWorkspaceExecutionState::Missing) != self.record.is_none() {
            return Err(WireBackendError::invalid(
                "execution record coverage differs",
            ));
        }
        if let WireWorkspaceExecutionState::AcceptedInProcess {
            service,
            generation,
            opening_incarnation,
            request_id,
            dispatch_revision,
        } = &self.execution
        {
            let record = self
                .record
                .as_ref()
                .ok_or_else(|| WireBackendError::invalid("missing execution original"))?;
            let service = service.to_api()?;
            if service.backend.as_str() != record.original.intent.target.backend
                || service.epoch == 0
                || *generation == 0
                || *opening_incarnation == 0
                || request_id.is_empty()
                || request_id.len() > 4096
                || request_id.chars().any(char::is_control)
                || *dispatch_revision <= record.revision
            {
                return Err(WireBackendError::invalid(
                    "invalid native acceptance correlation",
                ));
            }
        }
        Ok(())
    }
}
