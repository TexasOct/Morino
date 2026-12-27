//! Exact permission decisions owned by the same controller as observation and
//! responding registration. Original observers survive observation withdrawal.
use morino_api::{
    BackendHandle, BackendSnapshot, Command, CommandResult, ErrorCode, RequestHandle, RequestId,
    RequestPoll, ServiceId, SessionKey, WorkspaceKey,
    identity::{EventCursor, RuntimeLease},
    snapshots::SessionSnapshot,
};
use morino_domain::session::permission::{PermissionDecision, PermissionRequest};

use crate::controller::SessionController;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PermissionTarget {
    pub service: ServiceId,
    pub session: SessionKey,
    pub generation: u64,
    pub incarnation: Option<u64>,
    pub request: String,
}

impl PermissionTarget {
    fn same_request(&self, other: &Self) -> bool {
        self.service == other.service
            && self.session == other.session
            && self.generation == other.generation
            && self.request == other.request
    }

    fn from_snapshot(
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        request: &str,
    ) -> Option<Self> {
        let generation = snapshot.generation.filter(|generation| *generation != 0)?;
        if service.epoch == 0
            || service.validate_workspace(&snapshot.key.workspace).is_err()
            || snapshot
                .opening
                .as_ref()
                .is_some_and(|opening| opening.incarnation == 0)
        {
            return None;
        }
        Some(Self {
            service: service.clone(),
            session: snapshot.key.clone(),
            generation,
            incarnation: snapshot.opening.as_ref().map(|opening| opening.incarnation),
            request: request.to_owned(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PermissionView {
    pub target: PermissionTarget,
    pub request: PermissionRequest,
    pub enabled: bool,
    pub status: String,
}

pub struct DecisionIntent {
    /// UI processing watermark only, never a permission receipt.
    pub submission: u64,
    pub target: PermissionTarget,
    pub request: PermissionRequest,
    pub decision: PermissionDecision,
}

// Each proof lives only with the original it can retire. No global release or
// absence ledger survives independently of retained permission custody.
enum RemovalKind {
    SessionAbsent,
    RequestOrRuntimeGone,
    SessionReleased,
}

struct RemovalProof {
    cursor: EventCursor,
    lease: RuntimeLease,
    kind: RemovalKind,
}

struct Decision {
    target: PermissionTarget,
    request: RequestId,
    observed_at: EventCursor,
    removal: Option<RemovalProof>,
    handle: Option<RequestHandle<CommandResult>>,
    terminal: bool,
    status: String,
    blocked: bool,
    unreadable: bool,
}

#[derive(Default)]
pub(crate) struct PermissionDecisions {
    decisions: Vec<Decision>,
}

impl PermissionDecisions {
    pub(crate) fn inherit(&mut self, previous: &mut Self) {
        self.decisions.append(&mut previous.decisions);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.decisions.is_empty()
    }

    pub(crate) fn tick(&mut self) -> Vec<SessionKey> {
        let mut changed = Vec::new();
        for decision in &mut self.decisions {
            if decision.terminal {
                continue;
            }
            let Some(handle) = &decision.handle else {
                continue;
            };
            let result = match handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    if !decision.unreadable {
                        decision.status = format!(
                            "Cannot read the original response receipt: {error}. Outcome is unknown; the decision will not be resubmitted."
                        );
                        decision.unreadable = true;
                        changed.push(decision.target.session.clone());
                    }
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            let correlated = handle.id() == &decision.request
                && decision.request.service == decision.target.service
                && decision.request.sequence != 0;
            decision.terminal = true;
            decision.unreadable = false;
            match result {
                Ok(CommandResult::Applied { .. }) if correlated => {
                    decision.handle = None;
                    decision.status =
                        "Response accepted. Waiting for authoritative request removal.".into();
                }
                Err(error)
                    if correlated
                        && matches!(
                            error.code,
                            ErrorCode::Rejected
                                | ErrorCode::Denied
                                | ErrorCode::Unsupported
                                | ErrorCode::NotFound
                                | ErrorCode::StaleGeneration
                                | ErrorCode::Backpressure
                        ) =>
                {
                    decision.handle = None;
                    decision.status = format!(
                        "{} Review the current request before choosing again.",
                        crate::controller::error_copy::user_facing_error_summary(&error)
                    );
                    decision.blocked = false;
                }
                _ => {
                    decision.status = "Response outcome is unknown. It will not be submitted again; wait for authoritative request removal.".into();
                }
            }
            changed.push(decision.target.session.clone());
        }
        changed
    }

    pub(crate) fn settled(&self) -> bool {
        self.decisions
            .iter()
            .all(|decision| decision.terminal || decision.handle.is_none())
    }

    fn admit(
        &mut self,
        backend: &BackendHandle,
        cursor: &EventCursor,
        snapshot: &SessionSnapshot,
        intent: DecisionIntent,
    ) -> Result<(), String> {
        let target = &intent.target;
        if backend.identity() != target.service
            || PermissionTarget::from_snapshot(&target.service, snapshot, &target.request).as_ref()
                != Some(target)
            || snapshot.transition_prepared
            || !snapshot.permissions.iter().any(|request| {
                request == &intent.request
                    && request.id == target.request
                    && request.accepts(&intent.decision)
            })
        {
            return Err("Permission request or responding connection changed. Review the latest request before responding.".into());
        }
        if self
            .decisions
            .iter()
            .any(|decision| decision.target.same_request(target) && decision.blocked)
        {
            return Err("This permission decision already has an original receipt. It will not be resubmitted.".into());
        }
        if self.decisions.len() >= 256 {
            return Err(
                "Original permission receipt capacity reached; no response submitted.".into(),
            );
        }
        let handle = backend
            .command(Command::DecidePermission {
                lease: RuntimeLease {
                    service: target.service.clone(),
                    session: target.session.clone(),
                    generation: target.generation,
                },
                request: target.request.clone(),
                decision: intent.decision,
            })
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        let correlated = handle.id().service == target.service && handle.id().sequence != 0;
        self.decisions
            .retain(|decision| !decision.target.same_request(target));
        self.decisions.push(Decision {
            target: intent.target,
            request: handle.id().clone(),
            observed_at: cursor.clone(),
            removal: None,
            handle: Some(handle),
            terminal: false,
            status: if correlated {
                "Submitting response · waiting for the original receipt…".into()
            } else {
                "Response observer identity is invalid. Retaining it without resubmission.".into()
            },
            blocked: true,
            unreadable: false,
        });
        Ok(())
    }

    fn record_snapshot_removals(
        &mut self,
        service: &ServiceId,
        workspace: &WorkspaceKey,
        snapshot: &BackendSnapshot,
        complete: bool,
    ) {
        for decision in &mut self.decisions {
            if decision.removal.is_some()
                || decision.target.service != *service
                || decision.target.session.workspace != *workspace
                || snapshot.cursor.service != *service
                || decision.observed_at.service != *service
                || snapshot.cursor.revision < decision.observed_at.revision
            {
                continue;
            }
            let current = snapshot
                .sessions
                .iter()
                .find(|session| session.key == decision.target.session);
            let kind = match current {
                Some(session)
                    if session.generation != Some(decision.target.generation)
                        || !session
                            .permissions
                            .iter()
                            .any(|request| request.id == decision.target.request) =>
                {
                    Some(RemovalKind::RequestOrRuntimeGone)
                }
                None if complete => Some(RemovalKind::SessionAbsent),
                _ => None,
            };
            if let Some(kind) = kind {
                decision.removal = Some(RemovalProof {
                    cursor: snapshot.cursor.clone(),
                    lease: RuntimeLease {
                        service: decision.target.service.clone(),
                        session: decision.target.session.clone(),
                        generation: decision.target.generation,
                    },
                    kind,
                });
            }
        }
    }

    pub(crate) fn record_release(&mut self, cursor: &EventCursor, lease: &RuntimeLease) {
        for decision in &mut self.decisions {
            if decision.removal.is_none()
                && decision.target.service == cursor.service
                && decision.observed_at.service == cursor.service
                && lease.service == cursor.service
                && decision.target.session == lease.session
                && decision.target.generation == lease.generation
                && cursor.revision >= decision.observed_at.revision
            {
                decision.removal = Some(RemovalProof {
                    cursor: cursor.clone(),
                    lease: lease.clone(),
                    kind: RemovalKind::SessionReleased,
                });
            }
        }
    }

    pub(crate) fn reclaim_removed(&mut self) -> Vec<SessionKey> {
        let mut changed = Vec::new();
        self.decisions.retain(|decision| {
            // Pending/poll-Busy/unreadable originals remain owned even after
            // positive removal. Withdrawal or inheritance cannot erase proof.
            let removed = decision.terminal
                && decision.removal.as_ref().is_some_and(|proof| {
                    proof.cursor.service == decision.target.service
                        && decision.observed_at.service == decision.target.service
                        && proof.cursor.revision >= decision.observed_at.revision
                        && proof.lease.service == decision.target.service
                        && proof.lease.session == decision.target.session
                        && proof.lease.generation == decision.target.generation
                        && matches!(
                            proof.kind,
                            RemovalKind::SessionAbsent
                                | RemovalKind::RequestOrRuntimeGone
                                | RemovalKind::SessionReleased
                        )
                });
            if removed {
                changed.push(decision.target.session.clone());
            }
            !removed
        });
        changed
    }
}

impl SessionController {
    pub(crate) fn record_permission_removals(&mut self) {
        let client = &self.client;
        if client.closed || client.resync || client.subscription.is_none() {
            return;
        }
        if let Some(snapshot) = &self.workspace_state.snapshot {
            let complete = self.workspace_state.complete_at.as_ref() == Some(&snapshot.cursor);
            self.permission_decisions.record_snapshot_removals(
                &client.service,
                &client.workspace,
                snapshot,
                complete,
            );
            self.extension_responses.record_snapshot_removals(
                &client.service,
                &client.workspace,
                snapshot,
                complete,
            );
        }
    }

    /// The controller's own validated observation and registration are the only
    /// authority. Callers cannot pass a replacement snapshot or a later grant.
    pub fn decide_permission(&mut self, intent: DecisionIntent) -> Result<(), String> {
        let client = &self.client;
        if client.closed
            || client.resync
            || client.permission_consumer.is_none()
            || client.subscription.is_none()
        {
            return Err("No responding connection is registered.".into());
        }
        let canonical = self
            .workspace_state
            .snapshot
            .as_ref()
            .ok_or("Permission observation is unavailable")?;
        let snapshot = canonical
            .sessions
            .iter()
            .find(|snapshot| snapshot.key == intent.target.session)
            .ok_or("Permission session is no longer observed")?;
        self.permission_decisions
            .admit(&client.backend, &canonical.cursor, snapshot, intent)
    }

    pub fn permission_view(&self, key: &SessionKey) -> Vec<PermissionView> {
        let client = &self.client;
        let Some(snapshot) = self.workspace_state.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .sessions
                .iter()
                .find(|snapshot| &snapshot.key == key)
        }) else {
            return Vec::new();
        };
        let ready = !client.closed
            && !client.resync
            && client.subscription.is_some()
            && client.permission_consumer.is_some();
        snapshot
            .permissions
            .iter()
            .filter_map(|request| {
                let target =
                    PermissionTarget::from_snapshot(&client.service, snapshot, &request.id)?;
                let decision = self
                    .permission_decisions
                    .decisions
                    .iter()
                    .find(|decision| decision.target.same_request(&target));
                let status = if snapshot.transition_prepared {
                    "Session transition is pending; responses are disabled.".into()
                } else if let Some(decision) = decision {
                    decision.status.clone()
                } else if ready {
                    String::new()
                } else if client.permission_request.is_some() {
                    "Registering permission response capability…".into()
                } else {
                    "No responding connection is registered.".into()
                };
                Some(PermissionView {
                    target,
                    request: request.clone(),
                    enabled: ready
                        && !snapshot.transition_prepared
                        && decision.is_none_or(|decision| !decision.blocked),
                    status,
                })
            })
            .collect()
    }
}
