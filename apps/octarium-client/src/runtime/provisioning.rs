//! Original-only first send on the captured registry lane. A loaded intent
//! can be inspected but can never produce a fresh prepared execution.
use super::{ClientControl, Connection, PaneIntent, ServiceId};
use crate::ipc::{WorkspaceExecutionOriginal, WorkspaceReservationOriginal};
use octarium_api::{DraftScope, SessionKey, workspace::drafts::*};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_ui_sessions::{controller::SessionDraftStore, surface::DraftSubmission};
use octarium_ui_workspace::{
    controller::{
        ProjectScope,
        creation::{BeginDraft, FirstSend, FirstSendEffect},
    },
    provisioning::{WorkspaceExecutionOutcome, WorkspaceProvisioningOutcome},
};
use std::path::Path;

impl Connection {
    pub(crate) async fn deliver_draft(&self, submission: DraftSubmission) -> Result<(), String> {
        let origin = submission.origin.clone();
        let request = origin.request;
        let service = origin.registry.clone();
        let project = origin.project.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.panes
            .try_send(PaneIntent::new(
                (request, service, project, tx),
                |(request, service, project, tx), worker| {
                    let admitted = worker.current_registry(request, &service)
                        && worker
                            .daemons
                            .projects_for_backend(&service.backend, &worker.model.projects)
                            .iter()
                            .any(|r| r.id == project && !r.archived);
                    let control = admitted
                        .then(|| {
                            worker
                                .daemons
                                .control_for_service(&worker.backend, &service)
                                .ok()
                                .cloned()
                        })
                        .flatten();
                    let _ = tx.send((control, worker.backend.client_directory().to_path_buf()));
                },
            ))
            .map_err(|_| "Workspace registry busy")?;
        self.worker_notify.notify_one();
        let (control, root) = rx.await.map_err(|_| "Workspace registry closed")?;
        let control = control.ok_or("Workspace registry changed")?;
        let result = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(attempt(&control, &root, submission))
        })
        .await
        .map_err(message)?;
        // Selection is conditional on the original navigation request, even
        // when another workspace opened while Execute was in flight.
        let destination = result?;
        self.select_provisioned(
            destination.workspace,
            request,
            origin.registry,
            origin.project,
        )?;
        Ok(())
    }
}

fn message(err: impl std::fmt::Display) -> String {
    err.to_string()
}
const STALE: &str = "Workspace draft or original changed";
const UNKNOWN: &str = "The original send has no confirmed receipt";
async fn read(
    job: Result<WorkspaceDraftJob, octarium_api::BackendError>,
) -> Result<WorkspaceDraft, String> {
    job.map_err(message)?
        .await
        .map_err(message)?
        .ok_or_else(|| STALE.into())
}

// Runs on a blocking executor. The store owns its own bounded FIFO. Keeping
// this task alive across page teardown lets an admitted original settle.
async fn attempt(
    control: &ClientControl,
    root: &Path,
    input: DraftSubmission,
) -> Result<SessionKey, String> {
    let DraftSubmission {
        store,
        draft,
        revision,
        origin,
        inspect,
    } = input;
    let window = store.primary_window();
    let service = &origin.registry;
    let mut source = read(store.load(window.clone())).await?;
    if source.draft != draft
        || source.revision != revision
        || source.intent.as_ref().map(|i| &i.operation) != inspect.as_ref()
        || origin.workspace.is_some()
    {
        return Err(STALE.into());
    }
    let target = match &source.intent {
        Some(intent) => &intent.target,
        None => source.content.target.as_ref().ok_or(STALE)?,
    };
    if target.backend != service.backend || target.project != origin.project {
        return Err(STALE.into());
    }
    if source.acceptance.is_some() {
        return settle(&store, root, source).await;
    }
    let (mut send, outcome) = if let Some(intent) = source.intent.clone() {
        let proposal = source.provisioning.clone().ok_or(UNKNOWN)?;
        let original = WorkspaceDraftProvisioningOriginal {
            intent,
            workspace: proposal.workspace,
            session: proposal.session,
        };
        let send = FirstSend::recover(original.clone()).map_err(|_| STALE)?;
        let lookup = WorkspaceReservationOriginal::new(
            original.intent,
            original.workspace,
            original.session,
        )
        .map_err(message)?;
        (send, lookup.inspect(control, service))
    } else {
        preflight(control, &source, service)?;
        let operation = WorkspaceProvisioningId::generate().map_err(message)?;
        let original = WorkspaceDraftProvisioningOriginal {
            intent: WorkspaceDraftIntent {
                operation,
                draft: draft.clone(),
                source_revision: revision,
                target: target.clone(),
                payload: source.content.payload.clone(),
            },
            workspace: WorkspaceId::new(),
            session: SessionId::new_provisional(),
        };
        original.validate().map_err(message)?;
        let prepared = control
            .prepare_workspace_reservation(
                service,
                original.intent.clone(),
                original.workspace.clone(),
                original.session.clone(),
            )
            .map_err(message)?;
        source = read(store.freeze_with_proposal(window.clone(), original.clone())).await?;
        let begin = BeginDraft {
            window: window.clone(),
            draft: draft.clone(),
            project: ProjectScope {
                backend: service.backend.clone(),
                project: origin.project,
            },
        };
        let (send, FirstSendEffect::Reserve(_)) =
            FirstSend::start(begin, original).map_err(|_| STALE)?
        else {
            return Err(STALE.into());
        };
        (send, prepared.execute())
    };
    let reservation = match outcome {
        WorkspaceProvisioningOutcome::Reserved(r) => *r,
        WorkspaceProvisioningOutcome::Busy(e) | WorkspaceProvisioningOutcome::Unknown(e) => {
            return Err(e);
        }
        WorkspaceProvisioningOutcome::Missing => return Err(UNKNOWN.into()),
    };
    if inspect.is_some() {
        send.inspected(&reservation).map_err(|_| STALE)?;
    } else if !matches!(
        send.reserved(reservation.clone()),
        Ok(FirstSendEffect::Prepare(_))
    ) {
        return Err(STALE.into());
    }
    let receipt = send.receipt().ok_or(STALE)?.reservation.clone();
    source =
        read(store.retain_reservation(window.clone(), draft.clone(), source.revision, receipt))
            .await?;
    let original = WorkspaceExecutionOriginal::new(reservation.clone()).map_err(message)?;
    let outcome = if inspect.is_some() {
        original.inspect(control, service)
    } else {
        let request = control
            .prepare_workspace_execution(service, original)
            .map_err(message)?;
        let marker = request.draft_execution().map_err(message)?;
        source = read(store.begin_execution(
            window.clone(),
            draft.clone(),
            source.revision,
            marker.clone(),
        ))
        .await?;
        send.execution_retained(marker).map_err(|_| STALE)?;
        request.execute()
    };
    let ack = match outcome {
        WorkspaceExecutionOutcome::Accepted(ack) => ack,
        WorkspaceExecutionOutcome::Busy(e) | WorkspaceExecutionOutcome::Unknown(e) => {
            return Err(e);
        }
        WorkspaceExecutionOutcome::Refused(e) => return Err(message(e)),
        _ => return Err(UNKNOWN.into()),
    };
    let execution = source.execution.as_ref().ok_or(UNKNOWN)?;
    if inspect.is_some() {
        send.inspected_delivery(&reservation, ack.clone())
    } else {
        send.delivered(&reservation, execution, ack.clone())
    }
    .map_err(|_| STALE)?;
    let accepted = WorkspaceDraftAcceptance {
        operation: reservation.intent.operation,
        destination: reservation.destination,
        service_epoch: ack.service.epoch,
        generation: ack.generation,
        opening_incarnation: ack.opening_incarnation,
        request_id: ack.request_id,
        dispatch_revision: ack.dispatch_revision,
    };
    let source = read(store.retain_acceptance(window, draft, source.revision, accepted)).await?;
    settle(&store, root, source).await
}

fn preflight(
    control: &ClientControl,
    source: &WorkspaceDraft,
    service: &ServiceId,
) -> Result<(), String> {
    let target = source.content.target.as_ref().ok_or(STALE)?;
    let payload = &source.content.payload;
    if !matches!(&target.agent,WorkspaceDraftAgent::Session{agent} if agent=="pi")
        || target.settings.model.is_none()
        || service.epoch == 0
        || !control.supports_workspace_provisioning_reserve()
        || !control.supports_workspace_execution()
        || (!payload.attachments.is_empty() && !control.supports_workspace_image_execution())
    {
        return Err("First send requires a supported Pi model and daemon".into());
    }
    if source.settled.len() >= MAX_SETTLED_WORKSPACE_DRAFTS {
        return Err("Workspace draft history is full".into());
    }
    payload.first_prompt_images().map_err(message)?;
    Ok(())
}

async fn settle(
    store: &octarium_ui_core::store::WorkspaceDraftStore,
    root: &Path,
    source: WorkspaceDraft,
) -> Result<SessionKey, String> {
    let handoff = WorkspaceDraftHandoff::from_source(&source).map_err(message)?;
    let key = handoff.destination().clone();
    SessionDraftStore::new(
        root.join("session-drafts-v1"),
        DraftScope::new(
            key.workspace.backend.clone(),
            key.workspace.workspace.clone(),
        ),
    )
    .retain_workspace_handoff(&handoff)
    .map_err(message)?;
    read(store.settle_source(source.window, source.draft, source.revision, handoff, true)).await?;
    Ok(key)
}

#[cfg(all(test, unix))]
mod tests;
