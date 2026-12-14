use super::*;
use crate::ipc::fixtures::ScriptedControl;
use octarium_api::{
    BackendId, WorkspaceKey,
    workspace::provisioning::{
        WorkspaceProvisioningClient, WorkspaceReservationRecord, WorkspaceReservationState,
    },
};
use octarium_domain::workspace::ProjectId;
use octarium_protocol::Outcome;
use octarium_ui_core::store::WorkspaceDraftStore;
use octarium_ui_sessions::surface::DraftOrigin;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{OPERATION_BOOTSTRAP, WireBootstrap, WireCapabilities},
    ids::WireBackendId,
    registry::{CLIENT_IMPORT_FORMAT, WireClientImport},
    workspace::provisioning::*,
};
use std::sync::{Arc, Mutex};

fn service(epoch: u128) -> ServiceId {
    ServiceId {
        backend: BackendId::parse("settings-import").unwrap(),
        epoch,
    }
}
fn content() -> WorkspaceDraftContent {
    WorkspaceDraftContent {
        project_selection: None,
        target: Some(WorkspaceDraftTarget {
            worktree_base: None,
            backend: service(7).backend,
            project: ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap(),
            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
            settings: WorkspaceDraftSettings {
                model: Some(WorkspaceDraftModel {
                    provider: "provider".into(),
                    id: "model".into(),
                }),
                thinking: None,
            },
        }),
        payload: WorkspaceDraftPayload {
            text: "first message".into(),
            attachments: vec![],
        },
    }
}
fn submission(
    store: &WorkspaceDraftStore,
    source: &WorkspaceDraft,
    epoch: u128,
) -> DraftSubmission {
    DraftSubmission {
        store: store.clone(),
        draft: source.draft.clone(),
        revision: source.revision,
        origin: DraftOrigin {
            workspace: None,
            request: 1,
            registry: service(epoch),
            project: source.content.target.as_ref().unwrap().project.clone(),
        },
        inspect: source.intent.as_ref().map(|i| i.operation.clone()),
    }
}
#[derive(Default)]
struct History {
    record: Option<WorkspaceReservationRecord>,
    actions: Vec<String>,
}
fn completed(value: impl serde::Serialize) -> Outcome {
    Outcome::Completed {
        body: serde_json::to_value(value).unwrap(),
    }
}

fn peer(history: Arc<Mutex<History>>, epoch: u128, pending: bool) -> ScriptedControl {
    let expected = service(epoch);
    let backend = WireBackendId {
        value: expected.backend.as_str().into(),
    };
    let artifact = WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: backend.clone(),
        format: CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    ScriptedControl::with_registry_at(artifact, (&expected).into(), move |op| {
        let mut h = history.lock().unwrap();
        match op.name.as_str() {
            OPERATION_BOOTSTRAP => {
                let mut capabilities = WireCapabilities::catalog();
                capabilities.backend = backend.clone();
                capabilities.epoch = epoch;
                for feature in [
                    FEATURE_WORKSPACE_PROVISIONING_RESERVE,
                    FEATURE_WORKSPACE_PROVISIONING_WORKTREE,
                    FEATURE_WORKSPACE_EXECUTION,
                    FEATURE_WORKSPACE_IMAGE_EXECUTION,
                ] {
                    if !capabilities.features.iter().any(|s| s == feature) {
                        capabilities.features.push(feature.into());
                    }
                }
                Some(completed(WireBootstrap {
                    schema: WIRE_SCHEMA_VERSION,
                    service: (&expected).into(),
                    capabilities,
                }))
            }
            OPERATION_WORKSPACE_PROVISIONING => {
                let wire: WireWorkspaceProvisioningRequest =
                    serde_json::from_value(op.arguments.clone()).unwrap();
                match wire
                    .to_command(WorkspaceProvisioningClient::parse("settings-import").unwrap())
                    .unwrap()
                {
                    WorkspaceProvisioningCommand::Reserve { request, .. } => {
                        assert!(h.record.is_none());
                        h.actions.push("reserve".into());
                        h.record = Some(WorkspaceReservationRecord {
                            state: WorkspaceReservationState::Reserved,
                            revision: 5,
                            membership_epoch: 5,
                            effective_agent: "pi".into(),
                            effective_settings: request.intent.target.settings.clone(),
                            destination: SessionKey {
                                workspace: WorkspaceKey {
                                    backend: expected.backend.clone(),
                                    workspace: request.workspace.clone(),
                                },
                                session: request.session.clone(),
                            },
                            original: *request,
                        });
                    }
                    WorkspaceProvisioningCommand::Inspect { operation, .. } => {
                        assert_eq!(
                            operation,
                            h.record.as_ref().unwrap().original.intent.operation
                        );
                        h.actions.push("inspect reservation".into());
                    }
                }
                let record = h.record.as_ref().unwrap();
                Some(completed(WireWorkspaceProvisioningReply {
                    schema: WIRE_SCHEMA_VERSION,
                    operation: record.original.intent.operation.as_str().into(),
                    record: Some(record.into()),
                }))
            }
            OPERATION_WORKSPACE_EXECUTION | OPERATION_WORKSPACE_IMAGE_EXECUTION => {
                let kind = op.arguments["action"]["kind"].as_str().unwrap();
                h.actions.push(format!(
                    "{kind} {}",
                    if op.name.as_str() == OPERATION_WORKSPACE_IMAGE_EXECUTION {
                        "images"
                    } else {
                        "text"
                    }
                ));
                let record = h.record.as_ref().unwrap();
                Some(completed(WireWorkspaceExecutionReply {
                    schema: WIRE_SCHEMA_VERSION,
                    operation: record.original.intent.operation.as_str().into(),
                    record: Some(record.into()),
                    execution: if pending {
                        WireWorkspaceExecutionState::Pending
                    } else {
                        WireWorkspaceExecutionState::AcceptedInProcess {
                            service: (&service(7)).into(),
                            generation: 2,
                            opening_incarnation: 3,
                            request_id: "native-ack".into(),
                            dispatch_revision: 6,
                        }
                    },
                }))
            }
            _ => None,
        }
    })
}
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn after_pending_only_inspect_may_settle_and_later_edits_survive() {
    let root = tempfile::tempdir().unwrap();
    let history = Arc::new(Mutex::new(History::default()));
    let original = peer(history.clone(), 7, true);
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let w = store.primary_window();
    let d = WorkspaceDraftId::generate().unwrap();
    let rt = runtime();
    let mut isolated = content();
    isolated.target.as_mut().unwrap().worktree_base = Some("a".repeat(40));
    let source = rt
        .block_on(read(store.save(w.clone(), d.clone(), 0, isolated)))
        .unwrap();
    let result = rt.block_on(attempt(
        &original.control,
        root.path(),
        submission(&store, &source, 7),
    ));
    assert_eq!(result.unwrap_err(), UNKNOWN);
    drop(original);
    drop(store);
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let pending = rt.block_on(read(store.load(w.clone()))).unwrap();
    assert_eq!(
        pending.intent.as_ref().unwrap().target.worktree_base,
        Some("a".repeat(40))
    );
    assert_eq!(
        history
            .lock()
            .unwrap()
            .record
            .as_ref()
            .unwrap()
            .original
            .intent
            .target
            .worktree_base,
        Some("a".repeat(40))
    );
    assert!(pending.execution.is_some() && pending.acceptance.is_none());
    let mut later = content();
    later.payload.text = "a later draft".into();
    let edited = rt
        .block_on(read(store.save(
            w.clone(),
            d,
            pending.revision,
            later.clone(),
        )))
        .unwrap();
    let replacement = peer(history.clone(), 8, false);
    let stale = submission(&store, &source, 8);
    assert_eq!(
        rt.block_on(attempt(&replacement.control, root.path(), stale))
            .unwrap_err(),
        STALE
    );
    let key = rt
        .block_on(attempt(
            &replacement.control,
            root.path(),
            submission(&store, &edited, 8),
        ))
        .unwrap();
    let settled = rt.block_on(read(store.load(w))).unwrap();
    assert!(settled.intent.is_none());
    assert_eq!(settled.content, later);
    assert_eq!(settled.settled.len(), 1);
    assert_eq!(settled.settled[0].handoff.destination(), &key);
    assert_eq!(settled.settled[0].handoff.acceptance().service_epoch, 7);
    assert_eq!(
        history.lock().unwrap().actions,
        [
            "reserve",
            "execute text",
            "inspect reservation",
            "inspect text"
        ]
    );
}

#[test]
fn unsupported_file_does_not_freeze_and_accepted_text_clears_only_after_handoff() {
    let root = tempfile::tempdir().unwrap();
    let history = Arc::new(Mutex::new(History::default()));
    let peer = peer(history.clone(), 7, false);
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let w = store.primary_window();
    let d = WorkspaceDraftId::generate().unwrap();
    let rt = runtime();
    let mut files = content();
    files
        .payload
        .attachments
        .push(WorkspaceDraftAttachment::TextFile {
            name: "note".into(),
            text: "note".into(),
        });
    let doc = rt
        .block_on(read(store.save(w.clone(), d.clone(), 0, files)))
        .unwrap();
    assert!(
        rt.block_on(attempt(
            &peer.control,
            root.path(),
            submission(&store, &doc, 7)
        ))
        .is_err()
    );
    assert_eq!(rt.block_on(read(store.load(w.clone()))).unwrap(), doc);
    let doc = rt
        .block_on(read(store.save(w.clone(), d, 1, content())))
        .unwrap();
    let key = rt
        .block_on(attempt(
            &peer.control,
            root.path(),
            submission(&store, &doc, 7),
        ))
        .unwrap();
    let settled = rt.block_on(read(store.load(w))).unwrap();
    assert!(settled.content.payload.is_empty());
    assert_eq!(settled.settled[0].handoff.destination(), &key);
    assert!(root.path().join("session-drafts-v1").is_dir());
    assert_eq!(history.lock().unwrap().actions, ["reserve", "execute text"]);
}

#[test]
fn image_ack_survives_a_failed_handoff_and_reopen_only_repairs_local_evidence() {
    let root = tempfile::tempdir().unwrap();
    let history = Arc::new(Mutex::new(History::default()));
    let peer = peer(history.clone(), 7, false);
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let w = store.primary_window();
    let d = WorkspaceDraftId::generate().unwrap();
    let rt = runtime();
    let mut image = content();
    image
        .payload
        .attachments
        .push(WorkspaceDraftAttachment::Image {
            mime_type: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
            display_name: Some("clipboard.png".into()),
        });
    let doc = rt
        .block_on(read(store.save(w.clone(), d, 0, image.clone())))
        .unwrap();
    let destination = root.path().join("session-drafts-v1");
    std::fs::write(&destination, b"unavailable").unwrap();
    assert!(
        rt.block_on(attempt(
            &peer.control,
            root.path(),
            submission(&store, &doc, 7)
        ))
        .is_err()
    );
    drop(store);
    let store = WorkspaceDraftStore::open(root.path()).unwrap();
    let accepted = rt.block_on(read(store.load(w.clone()))).unwrap();
    assert_eq!(accepted.content, image);
    assert!(accepted.acceptance.is_some());
    assert!(accepted.settled.is_empty());
    std::fs::remove_file(&destination).unwrap();
    let key = rt
        .block_on(attempt(
            &peer.control,
            root.path(),
            submission(&store, &accepted, 7),
        ))
        .unwrap();
    let settled = rt.block_on(read(store.load(w))).unwrap();
    assert_eq!(settled.settled[0].handoff.destination(), &key);
    assert_eq!(settled.settled[0].intent.payload, image.payload);
    assert!(settled.content.payload.is_empty());
    assert_eq!(
        history.lock().unwrap().actions,
        ["reserve", "execute images"]
    );
}
