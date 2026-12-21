//! Consuming Execute and original-only Inspect for one complete reservation.
//! Native acceptance is historical evidence, not a lease or draft settlement.
use octarium_api::{BackendError, ServiceId, workspace::drafts::WorkspaceDraftExecution};
use octarium_protocol::RequestId;
use octarium_ui_workspace::provisioning::WorkspaceExecutionOutcome;
use octarium_ui_workspace::provisioning::{
    Execute, ExecutionOriginal, Prepared, draft_execution, inspect_execution,
};
use octarium_wire::workspace::provisioning::{
    FEATURE_WORKSPACE_EXECUTION, FEATURE_WORKSPACE_IMAGE_EXECUTION, WireWorkspaceExecutionReply,
    WireWorkspaceReservationRecord,
};

use super::{WorkspaceReservation, receipt_error};
use crate::{ClientControl, RemoteClient, RemoteError};

#[cfg(test)]
mod tests {
    //! Real authenticated lanes: complete correlation and no replacement replay.
    use std::sync::{Arc, Mutex, mpsc};

    use octarium_api::{
        BackendId, SessionKey, WorkspaceKey,
        workspace::{
            drafts::{
                WorkspaceDraftAgent, WorkspaceDraftId, WorkspaceDraftIntent, WorkspaceDraftModel,
                WorkspaceDraftPayload, WorkspaceDraftSettings, WorkspaceDraftTarget,
                WorkspaceProvisioningId,
            },
            provisioning::WorkspaceReservationState,
        },
    };
    use octarium_domain::{SessionId, workspace::WorkspaceId};
    use octarium_protocol::{OperationRequest, Outcome};
    use octarium_wire::{
        WIRE_SCHEMA_VERSION,
        catalog::{OPERATION_BOOTSTRAP, WireBootstrap},
        ids::WireBackendId,
        registry::{CLIENT_IMPORT_FORMAT, WireClientImport},
        workspace::provisioning::{
            OPERATION_WORKSPACE_EXECUTION, OPERATION_WORKSPACE_IMAGE_EXECUTION,
            WireWorkspaceExecutionAction, WireWorkspaceExecutionRequest,
            WireWorkspaceExecutionState,
        },
    };

    use super::*;
    use crate::ipc::fixtures::ScriptedControl;

    fn service(epoch: u128) -> ServiceId {
        ServiceId {
            backend: BackendId::parse("settings-import").unwrap(),
            epoch,
        }
    }

    fn original() -> WorkspaceExecutionOriginal {
        let workspace = WorkspaceId::parse("reserved-workspace").unwrap();
        let session = SessionId::new("reserved-session");
        let target = WorkspaceDraftTarget {
            worktree_base: None,
            backend: service(7).backend,
            project: octarium_domain::workspace::ProjectId::from_persisted_path(
                std::path::Path::new("/tmp/project"),
            )
            .unwrap(),
            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
            settings: WorkspaceDraftSettings {
                model: Some(WorkspaceDraftModel {
                    provider: "provider".into(),
                    id: "model".into(),
                }),
                thinking: Some("high".into()),
                options: Vec::new(),
            },
        };
        WorkspaceExecutionOriginal::new(WorkspaceReservation {
            intent: WorkspaceDraftIntent {
                operation: WorkspaceProvisioningId::generate().unwrap(),
                draft: WorkspaceDraftId::generate().unwrap(),
                source_revision: 4,
                target: target.clone(),
                payload: WorkspaceDraftPayload {
                    text: "hello once".into(),
                    attachments: vec![],
                },
            },
            workspace: workspace.clone(),
            session: session.clone(),
            state: WorkspaceReservationState::Reserved,
            revision: 5,
            destination: SessionKey {
                workspace: WorkspaceKey {
                    backend: target.backend,
                    workspace,
                },
                session,
            },
            membership_epoch: 5,
            effective_agent: "pi".into(),
            effective_settings: target.settings,
        })
        .unwrap()
    }

    fn completed(value: impl serde::Serialize) -> Outcome {
        Outcome::Completed {
            body: serde_json::to_value(value).unwrap(),
        }
    }

    fn bootstrap(expected: &ServiceId, feature: bool) -> WireBootstrap {
        let mut capabilities = octarium_wire::catalog::WireCapabilities::catalog();
        capabilities.backend = WireBackendId {
            value: expected.backend.as_str().into(),
        };
        capabilities.epoch = expected.epoch;
        if feature {
            capabilities
                .features
                .push(FEATURE_WORKSPACE_EXECUTION.into());
        }
        WireBootstrap {
            schema: WIRE_SCHEMA_VERSION,
            service: expected.into(),
            capabilities,
            can_manage_host: true,
            can_manage_pairing: true,
        }
    }

    fn peer(
        expected: ServiceId,
        feature: bool,
        operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
    ) -> ScriptedControl {
        let artifact = WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: WireBackendId {
                value: expected.backend.as_str().into(),
            },
            format: CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        };
        ScriptedControl::with_registry_at(artifact, (&expected).into(), move |request| {
            operations(request).or_else(|| {
                (request.name.as_str() == OPERATION_BOOTSTRAP)
                    .then(|| completed(bootstrap(&expected, feature)))
            })
        })
    }

    fn reply(
        original: &WorkspaceExecutionOriginal,
        execution: WireWorkspaceExecutionState,
    ) -> WireWorkspaceExecutionReply {
        WireWorkspaceExecutionReply {
            schema: WIRE_SCHEMA_VERSION,
            operation: original.reservation().intent.operation.as_str().to_owned(),
            record: (!matches!(execution, WireWorkspaceExecutionState::Missing))
                .then(|| original.wire_record()),
            execution,
        }
    }

    fn accepted(epoch: u128) -> WireWorkspaceExecutionState {
        WireWorkspaceExecutionState::AcceptedInProcess {
            service: (&service(epoch)).into(),
            generation: 2,
            opening_incarnation: 3,
            request_id: "native-prompt-4".into(),
            dispatch_revision: 6,
        }
    }

    #[test]
    fn preparation_captures_complete_record_and_only_consuming_execute_sends() {
        let original = original();
        let wire = original.wire_record();
        let expected_wire = wire.clone();
        let calls = Arc::new(Mutex::new(0));
        let seen = calls.clone();
        let response = reply(&original, accepted(7));
        let peer = peer(service(7), true, move |request| {
            if request.name.as_str() != OPERATION_WORKSPACE_EXECUTION {
                return None;
            }
            let value: WireWorkspaceExecutionRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            value.validate().unwrap();
            let WireWorkspaceExecutionAction::Execute {
                expected_service,
                record,
            } = value.action
            else {
                panic!("Execute only")
            };
            assert_eq!(expected_service.to_api().unwrap(), service(7));
            assert_eq!(*record, expected_wire);
            assert!(
                !request
                    .arguments
                    .to_string()
                    .contains("wire-client-omitted")
            );
            *seen.lock().unwrap() += 1;
            Some(completed(response.clone()))
        });
        assert!(peer.control.supports_workspace_execution());
        let prepared = peer
            .control
            .prepare_workspace_execution(&service(7), original.clone())
            .unwrap();
        assert_eq!(prepared.original(), original);
        assert_eq!(prepared.id().epoch.0, 7);
        let execution = prepared.draft_execution().unwrap();
        assert_eq!(execution.backend, service(7).backend);
        assert_eq!(execution.service_epoch, prepared.id().epoch.0);
        assert_eq!(execution.sequence, prepared.id().sequence);
        assert_eq!(*calls.lock().unwrap(), 0);
        let WorkspaceExecutionOutcome::Accepted(acceptance) = prepared.execute() else {
            panic!("accepted original")
        };
        assert_eq!(acceptance.service, service(7));
        assert_eq!(acceptance.request_id, "native-prompt-4");
        assert_eq!(*calls.lock().unwrap(), 1);
        let dropped = peer
            .control
            .prepare_workspace_execution(&service(7), original)
            .unwrap();
        drop(dropped);
        assert_eq!(*calls.lock().unwrap(), 1, "drop must not send");
    }

    #[test]
    fn images_require_the_negotiated_image_route_and_never_fall_back_to_text() {
        let mut reservation = original().reservation().clone();
        reservation.intent.payload.attachments.push(
            octarium_api::workspace::drafts::WorkspaceDraftAttachment::Image {
                mime_type: "image/png".into(),
                data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a1FUAAAAASUVORK5CYII=".into(),
                display_name: None,
            },
        );
        let original = WorkspaceExecutionOriginal::new(reservation).unwrap();
        let older = peer(service(7), true, |request| {
            assert_eq!(request.name.as_str(), OPERATION_BOOTSTRAP);
            None
        });
        assert!(matches!(
            older
                .control
                .prepare_workspace_execution(&service(7), original.clone()),
            Err(RemoteError::Unsupported(_))
        ));

        let record = original.wire_record();
        let response = reply(&original, accepted(7));
        let newer = peer(service(7), true, move |request| {
            match request.name.as_str() {
                OPERATION_BOOTSTRAP => {
                    let mut advertised = bootstrap(&service(7), true);
                    advertised
                        .capabilities
                        .features
                        .push(FEATURE_WORKSPACE_IMAGE_EXECUTION.into());
                    Some(completed(advertised))
                }
                OPERATION_WORKSPACE_IMAGE_EXECUTION => {
                    let request: WireWorkspaceExecutionRequest =
                        serde_json::from_value(request.arguments.clone()).unwrap();
                    let WireWorkspaceExecutionAction::Execute { record: actual, .. } =
                        request.action
                    else {
                        panic!("Execute expected")
                    };
                    assert_eq!(*actual, record);
                    Some(completed(response.clone()))
                }
                name if name == OPERATION_WORKSPACE_EXECUTION => {
                    panic!("never drop images and fall back to text")
                }
                _ => None,
            }
        });
        let prepared = newer
            .control
            .prepare_workspace_execution(&service(7), original)
            .unwrap();
        assert!(matches!(
            prepared.execute(),
            WorkspaceExecutionOutcome::Accepted(_)
        ));
    }

    #[test]
    fn compact_reservation_requires_complete_local_original_before_dropping_payload() {
        use octarium_api::workspace::drafts::{
            WorkspaceDraftAttachment, WorkspaceDraftProvisioningOriginal,
        };
        let mut receipt = original().reservation().clone();
        receipt.intent.payload.attachments = vec![
            WorkspaceDraftAttachment::TextFile {
                name: "a".into(),
                text: "first".into(),
            },
            WorkspaceDraftAttachment::TextFile {
                name: "b".into(),
                text: "second".into(),
            },
            WorkspaceDraftAttachment::TextFile {
                name: "a".into(),
                text: "first".into(),
            },
        ];
        let local = WorkspaceDraftProvisioningOriginal {
            intent: receipt.intent.clone(),
            workspace: receipt.workspace.clone(),
            session: receipt.session.clone(),
        };
        let compact = receipt.draft_reservation(&local).unwrap();
        assert_eq!(compact.revision, receipt.revision);
        assert_eq!(compact.destination, receipt.destination);
        assert_eq!(compact.membership_epoch, receipt.membership_epoch);
        assert_eq!(compact.effective_settings, receipt.effective_settings);
        let encoded = serde_json::to_value(&compact).unwrap();
        assert_eq!(encoded.as_object().unwrap().len(), 6);
        assert!(encoded.get("intent").is_none());
        assert!(encoded.get("payload").is_none());
        assert!(encoded.get("client").is_none());
        for case in 0..18 {
            let mut changed = receipt.clone();
            match case {
                0 => changed.intent.operation = WorkspaceProvisioningId::generate().unwrap(),
                1 => changed.intent.draft = WorkspaceDraftId::generate().unwrap(),
                2 => changed.intent.source_revision += 1,
                3 => changed.intent.target.backend = BackendId::parse("other").unwrap(),
                4 => {
                    changed.intent.target.project =
                        octarium_domain::workspace::ProjectId::from_persisted_path(
                            std::path::Path::new("/other"),
                        )
                        .unwrap()
                }
                5 => {
                    changed.intent.target.agent = WorkspaceDraftAgent::Session {
                        agent: "codex".into(),
                    }
                }
                6 => changed.intent.target.settings.thinking = None,
                7 => changed.intent.payload.text.push('!'),
                8 => changed.intent.payload.attachments.swap(0, 1),
                9 => {
                    changed.intent.payload.attachments.pop();
                }
                10 => changed.workspace = WorkspaceId::new(),
                11 => changed.session = SessionId::new("other"),
                12 => changed.revision = 0,
                13 => changed.membership_epoch += 1,
                14 => changed.destination.workspace.workspace = WorkspaceId::new(),
                15 => changed.destination.session = SessionId::new("other"),
                16 => changed.effective_agent = "codex".into(),
                _ => changed.effective_settings.thinking = None,
            }
            assert!(changed.draft_reservation(&local).is_err(), "case {case}");
        }
    }

    #[test]
    fn prepared_request_projection_preserves_full_epoch_and_never_sends() {
        let peer = peer(service(7), true, |request| {
            assert_ne!(request.name.as_str(), OPERATION_WORKSPACE_EXECUTION);
            None
        });
        let prepared = peer
            .control
            .prepare_workspace_execution(&service(7), original())
            .unwrap();
        // The projection copies the live protocol identity without a narrowing cast;
        // full-range wire bootstrap serialization is a separate transport contract.
        let mut id = prepared.id().clone();
        id.epoch.0 = u128::MAX;
        let fact = draft_execution(&id).unwrap();
        assert_eq!(fact.service_epoch, u128::MAX);
        assert_eq!(
            serde_json::to_value(&fact).unwrap()["service_epoch"],
            u128::MAX.to_string()
        );
        id.sequence = 0;
        assert!(draft_execution(&id).is_err());
        id.sequence = 1;
        id.epoch.0 = 0;
        assert!(draft_execution(&id).is_err());
        id.epoch.0 = 1;
        id.backend.clear();
        assert!(draft_execution(&id).is_err());
        drop(prepared);
    }

    #[test]
    fn preparation_checks_current_lane_feature_identity_and_replacement_not_cached_hint() {
        for (cached, current) in [(true, false), (false, true)] {
            let bootstraps = Arc::new(Mutex::new(0));
            let seen = bootstraps.clone();
            let peer = peer(service(7), cached, move |request| {
                if request.name.as_str() != OPERATION_BOOTSTRAP {
                    assert_ne!(request.name.as_str(), OPERATION_WORKSPACE_EXECUTION);
                    return None;
                }
                let mut n = seen.lock().unwrap();
                *n += 1;
                Some(completed(bootstrap(
                    &service(7),
                    if *n == 1 { cached } else { current },
                )))
            });
            assert_eq!(peer.control.supports_workspace_execution(), cached);
            let result = peer
                .control
                .prepare_workspace_execution(&service(7), original());
            if current {
                assert!(result.is_ok());
            } else {
                assert!(matches!(result, Err(RemoteError::Unsupported(_))));
            }
        }
        for corrupt in 0..5 {
            let bootstraps = Arc::new(Mutex::new(0));
            let seen = bootstraps.clone();
            let peer = peer(service(7), true, move |request| {
                assert_ne!(request.name.as_str(), OPERATION_WORKSPACE_EXECUTION);
                if request.name.as_str() != OPERATION_BOOTSTRAP {
                    return None;
                }
                let mut n = seen.lock().unwrap();
                *n += 1;
                let mut response = bootstrap(&service(7), true);
                if *n > 1 {
                    match corrupt {
                        0 => response.service.epoch += 1,
                        1 => response.capabilities.epoch += 1,
                        2 => {
                            response.capabilities.backend = WireBackendId {
                                value: "foreign".into(),
                            }
                        }
                        3 => response.schema += 1,
                        _ => {
                            response.service.backend = WireBackendId {
                                value: "foreign".into(),
                            }
                        }
                    }
                }
                Some(completed(response))
            });
            assert!(
                peer.control
                    .prepare_workspace_execution(&service(7), original())
                    .is_err()
            );
        }
        let original_peer = peer(service(7), true, |_| None);
        let replacement = peer(service(8), false, |request| {
            assert_ne!(request.name.as_str(), OPERATION_WORKSPACE_EXECUTION);
            None
        });
        *original_peer.control.control_lane.lock().unwrap() = replacement.control.client().clone();
        assert!(
            original_peer
                .control
                .prepare_workspace_execution(&service(7), original())
                .is_err()
        );
        assert!(matches!(
            original_peer
                .control
                .prepare_workspace_execution(&service(8), original()),
            Err(RemoteError::Unsupported(_))
        ));
    }

    #[test]
    fn lost_execute_reply_never_replays_and_replacement_only_inspects_historical_ack() {
        let original = original();
        let (entered, received) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let executes = Arc::new(Mutex::new(0));
        let seen = executes.clone();
        let response = reply(&original, accepted(7));
        let old_reply = response.clone();
        let peer = peer(service(7), true, move |request| {
            if request.name.as_str() != OPERATION_WORKSPACE_EXECUTION {
                return None;
            }
            assert_eq!(request.arguments["action"]["kind"], "execute");
            *seen.lock().unwrap() += 1;
            entered.send(()).unwrap();
            released.lock().unwrap().recv().unwrap();
            Some(completed(old_reply.clone()))
        });
        let prepared = peer
            .control
            .prepare_workspace_execution(&service(7), original.clone())
            .unwrap();
        let inspections = Arc::new(Mutex::new(0));
        let seen = inspections.clone();
        let operation = original.reservation().intent.operation.as_str().to_owned();
        let replacement = self::peer(service(8), false, move |request| {
            if request.name.as_str() != OPERATION_WORKSPACE_EXECUTION {
                return None;
            }
            assert_eq!(request.arguments["action"]["kind"], "inspect");
            assert_eq!(request.arguments["action"]["operation"], operation);
            *seen.lock().unwrap() += 1;
            Some(completed(response.clone()))
        });
        *peer.control.control_lane.lock().unwrap() = replacement.control.client().clone();
        let executing = std::thread::spawn(move || prepared.execute());
        received
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        peer.control
            .client()
            .disconnect("lost after Execute entered");
        release.send(()).unwrap();
        assert!(matches!(
            executing.join().unwrap(),
            WorkspaceExecutionOutcome::Unknown(_)
        ));
        assert_eq!(*executes.lock().unwrap(), 1);
        assert!(matches!(
            original.inspect(&peer.control, &service(7)),
            WorkspaceExecutionOutcome::Unknown(_)
        ));
        assert_eq!(
            *inspections.lock().unwrap(),
            0,
            "stale expected lane cannot send"
        );
        for _ in 0..2 {
            let WorkspaceExecutionOutcome::Accepted(acceptance) =
                original.inspect(&peer.control, &service(8))
            else {
                panic!("historical ACK")
            };
            assert_eq!(
                acceptance.service,
                service(7),
                "never rebase historical identity"
            );
        }
        assert_eq!(*inspections.lock().unwrap(), 2);
        assert_eq!(*executes.lock().unwrap(), 1);
    }

    #[test]
    fn invalid_capture_or_foreign_backend_never_sends() {
        let peer = peer(service(7), true, |request| {
            assert_ne!(request.name.as_str(), OPERATION_WORKSPACE_EXECUTION);
            None
        });
        let mut reservation = original().reservation().clone();
        reservation.membership_epoch += 1;
        assert!(WorkspaceExecutionOriginal::new(reservation).is_err());
        let original = original();
        let foreign = ServiceId {
            backend: BackendId::parse("foreign").unwrap(),
            epoch: 7,
        };
        assert!(
            peer.control
                .prepare_workspace_execution(&foreign, original.clone())
                .is_err()
        );
        assert!(matches!(
            original.inspect(&peer.control, &foreign),
            WorkspaceExecutionOutcome::Unknown(_)
        ));
        assert!(
            peer.control
                .prepare_workspace_execution(&service(0), original)
                .is_err()
        );
    }
}

/// Immutable observation custody for the entire durable reservation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceExecutionOriginal(ExecutionOriginal);
impl WorkspaceExecutionOriginal {
    pub fn new(reservation: WorkspaceReservation) -> Result<Self, BackendError> {
        ExecutionOriginal::new(reservation).map(Self)
    }

    pub fn reservation(&self) -> &WorkspaceReservation {
        self.0.reservation()
    }

    fn wire_record(&self) -> WireWorkspaceReservationRecord {
        self.0.wire_record()
    }

    /// Worker-only read on the explicitly expected same-backend control lane.
    /// A new daemon epoch may return old accepted identities without granting a
    /// current lease. Missing/Busy/Unknown never select or replay an Execute.
    pub fn inspect(
        &self,
        control: &ClientControl,
        expected: &ServiceId,
    ) -> WorkspaceExecutionOutcome {
        let result = (|| {
            self.check_backend(expected)?;
            let lane = control.control_client()?;
            check_lane(&lane, expected)?;
            inspect_execution(
                &lane.requests,
                expected,
                self.reservation().intent.operation.as_str().to_owned(),
            )
            .map_err(RemoteError::from)
        })();
        self.observe_reply(result, false)
    }

    fn check_backend(&self, expected: &ServiceId) -> Result<(), RemoteError> {
        if expected.backend != self.reservation().intent.target.backend {
            return Err(RemoteError::Closed(
                "the execution original belongs to another backend".into(),
            ));
        }
        Ok(())
    }

    fn observe_reply(
        &self,
        result: Result<WireWorkspaceExecutionReply, RemoteError>,
        executed: bool,
    ) -> WorkspaceExecutionOutcome {
        self.0
            .observe_reply(result.map_err(receipt_error), executed)
    }
}

fn check_lane(lane: &RemoteClient, expected: &ServiceId) -> Result<(), RemoteError> {
    if lane.server().backend_id != expected.backend.as_str()
        || lane.server().epoch.0 != expected.epoch
    {
        return Err(RemoteError::Closed(
            "the captured execution authority was replaced; inspect the original".into(),
        ));
    }
    Ok(())
}

impl ClientControl {
    /// Initial-lane display hint only. Preparation rechecks the admitted lane.
    pub fn supports_workspace_execution(&self) -> bool {
        self.supports_execution_feature(FEATURE_WORKSPACE_EXECUTION)
    }

    pub fn supports_workspace_image_execution(&self) -> bool {
        self.supports_execution_feature(FEATURE_WORKSPACE_IMAGE_EXECUTION)
    }

    fn supports_execution_feature(&self, required: &str) -> bool {
        self.bootstrap()
            .capabilities
            .features
            .iter()
            .any(|feature| feature == required)
    }

    /// Worker-only preparation validates the exact expected daemon and reads its
    /// current capabilities. It sends no Execute, Reserve or workspace acquire.
    /// The owner must durably retain may-have-sent custody before consuming it.
    pub fn prepare_workspace_execution(
        &self,
        expected: &ServiceId,
        original: WorkspaceExecutionOriginal,
    ) -> Result<PreparedWorkspaceExecution, RemoteError> {
        original.check_backend(expected)?;
        let image = !original.reservation().intent.payload.attachments.is_empty();
        let request = Execute::new(expected, original.wire_record(), image)?;
        let lane = self.control_client()?;
        check_lane(&lane, expected)?;
        let request = request.bind(lane.requests.clone(), expected)?;
        Ok(PreparedWorkspaceExecution { original, request })
    }
}

/// Not Clone. A consuming call uses only its captured lane and reserved request
/// ID; disconnect, replacement, dropping an observer or Unknown cannot replay it.
pub struct PreparedWorkspaceExecution {
    original: WorkspaceExecutionOriginal,
    request: Prepared<WireWorkspaceExecutionReply>,
}
impl PreparedWorkspaceExecution {
    pub fn id(&self) -> &RequestId {
        self.request.id()
    }

    pub fn original(&self) -> WorkspaceExecutionOriginal {
        self.original.clone()
    }

    /// Persist this exact may-have-sent identity before consuming this request.
    /// The returned fact cannot recreate the live prepared request after reload.
    pub fn draft_execution(&self) -> Result<WorkspaceDraftExecution, BackendError> {
        draft_execution(self.id())
    }

    pub fn execute(self) -> WorkspaceExecutionOutcome {
        let result = self.request.send().map_err(RemoteError::from);
        self.original.observe_reply(result, true)
    }
}
