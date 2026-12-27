//! Original child inspection requests, owned with the other session custody.
//!
//! Dispatch is not history: only exact request/target matches in the original
//! session snapshot are evidence. This module keeps each original request, its
//! handle, its unknown-outcome tombstone and its retained child `Reader`; the
//! scope/intent/view records, the reader projection and the bounded evidence
//! belong to `crate::subagents`. Views reach it through [`SessionHandle`].
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use crate::message::locale::SessionLocale;
use morino_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey, snapshots::SessionSnapshot,
};
use morino_domain::{
    session::subagents::{
        SubagentInspectionRequest, SubagentInspectionTarget,
        observation::{ObservationInspectRequest, ObservationInspection, ObservationTarget},
    },
    settings::locale::SupportedLocale,
};
use morino_ui_core::runtime::clock::AwakeDeadline;

use crate::controller::custody::SessionHandle;
use crate::subagents::{
    evidence::{self, ChildEvidence},
    model::inventory_rows,
    reading::Reader,
    stream::coherent_inspection,
    view_model::{InspectionIntent, InspectionScope, InspectionView},
};

struct Original {
    scope: InspectionScope,
    generation: u64,
    request: ObservationInspectRequest,
    handle: Option<RequestHandle<CommandResult>>,
    terminal: bool,
    blocked: bool,
    adoptable: bool,
    status: String,
    adopted: Option<Arc<ObservationInspection>>,
    evidence: Option<Arc<ChildEvidence>>,
    reader: Reader,
    /// This exact request received its own matching correlated evidence.
    received_current: bool,
    /// The reading projection and its coherent baseline were handed to a newer
    /// request; this original keeps only its receipt/unknown custody.
    reading_retired: bool,
    /// Snapshot revision already searched for a correlated reply.
    observed_revision: Option<u64>,
    observed_snapshot: Option<Weak<SessionSnapshot>>,
    observe_until: AwakeDeadline,
}

pub(crate) struct Inspections {
    originals: Vec<Original>,
    generation: u64,
    errors: HashMap<SessionKey, (InspectionIntent, String)>,
    locale: SessionLocale,
}

impl Default for Inspections {
    fn default() -> Self {
        Self {
            originals: Vec::new(),
            generation: 0,
            errors: HashMap::new(),
            locale: SessionLocale::new(SupportedLocale::default()),
        }
    }
}

impl Inspections {
    /// Retained child readings carry projected strings; a locale switch
    /// reprojects them in place so the panel translates with the rest of the UI.
    pub(crate) fn set_locale(&mut self, locale: SupportedLocale) -> bool {
        let mut changed = self.locale.locale() != locale;
        self.locale.set_locale(locale);
        for original in &mut self.originals {
            changed |= original.reader.set_locale(locale);
        }
        changed
    }

    fn feedback(&mut self, intent: InspectionIntent, error: String) {
        self.errors
            .insert(intent.scope.lease.session.clone(), (intent, error));
    }

    /// Revoke adoption only. Original handles and unknown outcomes stay.
    pub(crate) fn withdraw(&mut self) {
        self.errors.clear();
        for original in &mut self.originals {
            original.adoptable = false;
        }
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.originals.iter().all(|original| original.terminal)
    }

    fn latest(&self, session: &SessionKey) -> Option<&Original> {
        self.originals
            .iter()
            .rev()
            .find(|original| &original.scope.lease.session == session)
    }

    fn view(
        &self,
        connection: u64,
        service: Option<&ServiceId>,
        snapshot: &SessionSnapshot,
    ) -> InspectionView {
        let scope =
            service.and_then(|service| InspectionScope::capture(connection, service, snapshot));
        let latest = self.latest(&snapshot.key);
        let current =
            latest.filter(|original| original.adoptable && Some(&original.scope) == scope.as_ref());
        // An unresolved original retains custody across opening/runtime replacement.
        // Awaiting-evidence admission uses the request's own received fact, never the
        // coherent baseline (an inherited baseline is not this request's evidence).
        let blocked = self.originals.iter().any(|original| {
            original.scope.lease.session == snapshot.key
                && (!original.terminal
                    || original.blocked
                    || (original.adoptable
                        && !original.received_current
                        && original.handle.is_some()))
        });
        InspectionView {
            enabled: scope.is_some()
                && snapshot.conversation.subagent_observation.connected
                && !blocked,
            scope: scope.clone(),
            generation: latest.map_or(0, |original| original.generation),
            target: current.map(|original| original.request.target.clone()),
            status: current
                .map(|original| original.status.clone())
                .unwrap_or_else(|| {
                    if blocked {
                        "An original inspection still owns admission; no replay.".into()
                    } else {
                        String::new()
                    }
                }),
            error: self
                .errors
                .get(&snapshot.key)
                .filter(|(intent, _)| {
                    Some(&intent.scope) == scope.as_ref()
                        && intent.generation == latest.map_or(0, |original| original.generation)
                })
                .map(|(intent, error)| (intent.target.clone(), error.clone())),
            evidence: current.and_then(|original| original.evidence.clone()),
            reading: current.and_then(|original| original.reader.reading()),
        }
    }

    fn prune(&mut self, evict_other_inactive_for: Option<&SessionKey>) {
        let mut latest = HashMap::new();
        for (idx, original) in self.originals.iter().enumerate() {
            latest.insert(original.scope.lease.session.clone(), idx);
        }
        let mut idx = 0;
        self.originals.retain(|original| {
            let current_idx = idx;
            idx += 1;
            let keep_unresolved = !original.terminal
                || original.blocked
                || (original.adoptable && !original.received_current && original.handle.is_some())
                || (original.adoptable && !original.reading_retired);
            let is_latest = latest.get(&original.scope.lease.session) == Some(&current_idx);
            let evict_inactive_other = evict_other_inactive_for.is_some_and(|active_session| {
                &original.scope.lease.session != active_session && !original.adoptable
            });
            keep_unresolved || (is_latest && !evict_inactive_other)
        });
    }

    fn submit(
        &mut self,
        backend: &BackendHandle,
        connection: u64,
        snapshot: &SessionSnapshot,
        intent: InspectionIntent,
    ) -> Result<(), String> {
        let view = self.view(connection, Some(&backend.identity()), snapshot);
        if !view.enabled
            || view.scope.as_ref() != Some(&intent.scope)
            || view.generation != intent.generation
            || !contains(snapshot, &intent.target)
        {
            return Err("Inspection not submitted: source changed or an original request still owns admission.".into());
        }
        self.prune(None);
        if self.originals.len() >= 256 {
            self.prune(Some(&snapshot.key));
        }
        // Keep unresolved handles and unknown outcomes; never evict their custody.
        if self.originals.len() >= 256 {
            return Err("Inspection observer capacity reached; no request submitted.".into());
        }
        self.errors.remove(&snapshot.key);
        let generation = self
            .generation
            .checked_add(1)
            .ok_or("Inspection generation exhausted")?;
        let SubagentInspectionRequest::Observation(request) = backend
            .new_subagent_inspection_for(
                &snapshot.key,
                SubagentInspectionTarget::Observation(intent.target.clone()),
                200,
            )
            .map_err(|error| error.to_string())?;
        if request.target != intent.target {
            return Err("Inspection factory returned a foreign target; no dispatch.".into());
        }
        // The reading state owner is separate from request-handle custody. For the
        // same scope and exact target, the retained replay, presentation, grouping
        // and coherent baseline move to this request. The previous original keeps
        // its own adopted coherent baseline (its evidence fact is not rolled back),
        // its command observer, handle and bounded receipt; it is marked
        // reading-retired so it never re-projects or rebuilds a hidden reading, and
        // it never shares the mutable reader, so a late reply of the old request
        // cannot overwrite the current reading.
        let locale = self.locale.clone();
        let (previous_evidence, previous_adopted, reader) =
            match self.originals.iter_mut().rev().find(|original| {
                original.scope == intent.scope && original.request.target == intent.target
            }) {
                Some(original) => {
                    let mut reader = std::mem::replace(
                        &mut original.reader,
                        Reader::with_locale(locale.clone()),
                    );
                    reader.mark_refreshing();
                    original.reading_retired = true;
                    (original.evidence.clone(), original.adopted.clone(), reader)
                }
                None => (None, None, Reader::with_locale(locale)),
            };
        let result = backend.command(Command::InspectSubagentObservation {
            lease: intent.scope.lease.clone(),
            request: request.clone(),
        });
        let (handle, terminal, blocked, status) = match result {
            Ok(handle) => (
                Some(handle),
                false,
                false,
                "Awaiting original dispatch receipt and correlated child evidence…".into(),
            ),
            Err(error) => (
                None,
                true,
                !preadmission_refusal(error.code),
                format!(
                    "Inspection admission: {error}. {}",
                    if preadmission_refusal(error.code) {
                        "Explicit refresh is available."
                    } else {
                        "Outcome unknown; no replay."
                    }
                ),
            ),
        };
        self.generation = generation;
        self.originals.push(Original {
            scope: intent.scope,
            generation,
            request,
            handle,
            terminal,
            blocked,
            adoptable: true,
            status,
            adopted: previous_adopted,
            evidence: previous_evidence,
            reader,
            received_current: false,
            reading_retired: false,
            observed_revision: None,
            observed_snapshot: None,
            observe_until: AwakeDeadline::after(Duration::from_secs(30)),
        });
        Ok(())
    }

    fn reconcile(
        &mut self,
        connection: u64,
        service: Option<&ServiceId>,
        aggregate: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        details: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            let key = &original.scope.lease.session;
            let capture = |snapshot| {
                service.and_then(|service| InspectionScope::capture(connection, service, snapshot))
            };
            let detail = details
                .get(key)
                .filter(|snapshot| capture(snapshot) == Some(original.scope.clone()));
            let valid = aggregate
                .get(key)
                .and_then(|snapshot| capture(snapshot))
                .as_ref()
                == Some(&original.scope)
                && detail.is_none_or(|snapshot| contains(snapshot, &original.request.target));
            if original.adoptable && !valid {
                original.adoptable = false;
                changed = true;
            }
            let Some(snapshot) = detail.filter(|_| original.adoptable) else {
                continue;
            };
            // A snapshot carries one transcript revision for all observations, so
            // check both the snapshot pointer and revision to catch non-transcript
            // updates (such as correlated subagent replies) without re-searching on
            // idle ticks.
            if original
                .observed_snapshot
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|prev| Arc::ptr_eq(&prev, snapshot))
                && original.observed_revision == Some(snapshot.revision)
            {
                continue;
            }
            original.observed_snapshot = Some(Arc::downgrade(snapshot));
            original.observed_revision = Some(snapshot.revision);
            let Some(reply) = snapshot
                .conversation
                .subagent_observation
                .inspections
                .iter()
                .rev()
                .find(|inspection| original.request.matches(&inspection.reply))
            else {
                continue;
            };
            // A retired request owns no reading state: its receipt/unknown custody
            // still settles in `tick`, but it never re-projects evidence, adopts a
            // reading, or rebuilds a hidden reader from a late reply.
            if original.reading_retired {
                continue;
            }
            // Only this request's own matching reply completes its awaiting state;
            // an inherited coherent baseline is not its evidence.
            original.received_current = true;
            // Raw correlated source and adopted canonical batch stay separate: the
            // shared coherence owner keeps the last receipt-proven batch while the
            // producer's commit IDs catch up with its uncommitted live tail.
            let adopted = coherent_inspection(original.adopted.as_deref(), reply);
            // Compare the complete Backend-owned inspection (typed reply, raw
            // source, canonical batch and its diagnostics) instead of a producer
            // surrogate: hydration, watch errors and field diagnostics can all
            // change without a producer revision bump. This runs only once per new
            // snapshot revision, never on an idle tick.
            if original.adopted.as_deref() == Some(&adopted) {
                changed |= original.reader.settle();
                continue;
            }
            original.adopted = Some(Arc::new(adopted.clone()));
            original.evidence = Some(Arc::new(evidence::project(&adopted)));
            original.status = "Correlated evidence adopted; the child conversation reading is projected by the retained reader.".into();
            changed = true;
            changed |= original.reader.adopt(&adopted);
        }
        self.prune(None);
        self.errors
            .retain(|session, _| aggregate.contains_key(session) || details.contains_key(session));
        changed
    }

    fn tick(&mut self) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            if original.terminal {
                continue;
            }
            let Some(handle) = &original.handle else {
                continue;
            };
            let result = match handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    let status =
                        format!("Original inspection receipt unavailable: {error}. No replay.");
                    changed |= original.status != status;
                    original.status = status;
                    original.blocked = true;
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            changed = true;
            original.terminal = true;
            let correlated =
                handle.id().service == original.scope.lease.service && handle.id().sequence != 0;
            match result {
                Ok(CommandResult::ObservationInspectionDispatched { lease, request })
                    if correlated
                        && lease == original.scope.lease
                        && request == original.request =>
                {
                    original.blocked = false;
                    if !original.received_current {
                        original.status = "Dispatched; awaiting this request's correlated child evidence. Receipt is not history.".into();
                    }
                }
                Err(error) if correlated && terminal_refusal(error.code) => {
                    original.blocked = false;
                    original.handle = None;
                    original.status =
                        format!("Inspection refused: {error}. Explicit refresh is available.");
                }
                _ => {
                    original.blocked = true;
                    original.status =
                        "Original inspection outcome unknown or malformed. No replay.".into();
                }
            }
        }
        changed
    }
}

/// Inspection operations on the one custody allocation.
impl SessionHandle {
    fn with_inspections<R>(
        &self,
        operation: impl FnOnce(&mut Inspections) -> R,
    ) -> Result<R, String> {
        self.with(|owner| operation(&mut owner.inspections))
    }

    /// Reproject every retained child reading after a locale switch.
    pub fn set_reading_locale(&mut self, locale: SupportedLocale) -> bool {
        self.with_inspections(|owner| owner.set_locale(locale))
            .unwrap_or(false)
    }

    /// Admit one explicit Inspect/Refresh after revalidating its exact scope,
    /// generation and target against the current snapshot. Never a replay.
    pub fn inspect_child(
        &mut self,
        backend: &BackendHandle,
        connection: u64,
        snapshot: &SessionSnapshot,
        intent: InspectionIntent,
    ) -> Result<(), String> {
        self.with_inspections(|owner| owner.submit(backend, connection, snapshot, intent))?
    }

    /// Keep a refusal for the exact intent so the view can show it in place.
    pub fn inspection_feedback(&mut self, intent: InspectionIntent, error: String) {
        let _ = self.with_inspections(|owner| owner.feedback(intent, error));
    }

    pub fn inspection_view(
        &self,
        connection: u64,
        service: Option<&ServiceId>,
        snapshot: &SessionSnapshot,
    ) -> InspectionView {
        self.with_inspections(|owner| owner.view(connection, service, snapshot))
            .unwrap_or_default()
    }

    /// Keep an original inspection observable for a bounded interval even if its drawer closes.
    pub fn inspection_demands(
        &self,
        request: u64,
        service: &ServiceId,
        _now: Instant,
    ) -> HashSet<SessionKey> {
        self.with_inspections(|owner| {
            owner
                .originals
                .iter()
                .filter(|original| {
                    original.adoptable
                        && !original.reading_retired
                        && !original.received_current
                        && original.handle.is_some()
                        && !original.blocked
                        && !original.observe_until.is_expired()
                        && original.scope.connection == request
                        && original.scope.lease.service == *service
                })
                .map(|original| original.scope.lease.session.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    /// Poll original receipts, then adopt correlated replies from accepted
    /// snapshots. Withdrawn originals still settle their receipts.
    pub fn poll_inspections(
        &mut self,
        connection: u64,
        service: Option<&ServiceId>,
        aggregate: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        details: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    ) -> bool {
        self.with_inspections(|owner| {
            let ticked = owner.tick();
            ticked | owner.reconcile(connection, service, aggregate, details)
        })
        .unwrap_or(false)
    }
}

fn preadmission_refusal(code: ErrorCode) -> bool {
    code == ErrorCode::Busy || terminal_refusal(code)
}

// Busy after admission belongs to the original operation, not proof of no effect.
fn terminal_refusal(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::Rejected
            | ErrorCode::Backpressure
            | ErrorCode::NotFound
            | ErrorCode::StaleGeneration
            | ErrorCode::Unsupported
    )
}

fn contains(snapshot: &SessionSnapshot, target: &ObservationTarget) -> bool {
    let observed = &snapshot.conversation.subagent_observation;
    observed.snapshot.as_ref().is_some_and(|source| {
        source.epoch == target.epoch
            && source.owner_session_uuid == target.identity.owner_session_uuid
    }) && inventory_rows(
        snapshot.conversation.subagents.as_ref(),
        observed.snapshot.as_ref(),
        &HashSet::new(),
    )
    .iter()
    .any(|row| row.observation.as_ref() == Some(target))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::{
        SessionId, session::subagents::observation::ObservationTarget, workspace::WorkspaceId,
    };
    use serde_json::json;

    use super::*;

    /// A parent session snapshot with a live runtime and opening, under a service
    /// with a nonzero epoch, so an inspection scope can be captured.
    fn fixture() -> (ServiceId, SessionSnapshot) {
        let service = ServiceId {
            backend: BackendId::parse("inspection-test").unwrap(),
            epoch: 3,
        };
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("parent"),
        };
        (
            service,
            crate::controller::input::drafts::composer::test_snapshot(&key),
        )
    }

    #[test]
    fn inherited_baseline_is_not_received_current_and_retired_reply_cannot_rebuild_reading() {
        let (service, mut snapshot) = fixture();
        let observed = &mut snapshot.conversation.subagent_observation;
        observed.connected = true;
        observed.snapshot = Some(serde_json::from_value(json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "coverage":{"complete":true,"modes":[],"limitations":[]},
        "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
            "kind":"agent","label":"child","state":"running","children":[]}],
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0}
    })).unwrap());
        let reply = serde_json::from_value(json!({
        "kind":"morino.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
        "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
        "fields":{"task":"absent","transcript":"available","output":"absent"},
        "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
        "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[]}
    })).unwrap();
        let inspection = Arc::new(ObservationInspection {
            reply,
            history: None,
            source: "original source".into(),
        });
        let scope = InspectionScope::capture(3, &service, &snapshot).unwrap();
        let request = ObservationInspectRequest {
            request_id: inspection.reply.request_id.clone(),
            target: inspection.reply.target.clone(),
            limit: 200,
        };
        let mut reader = Reader::default();
        reader.adopt(&inspection);
        reader.mark_refreshing();
        let mut owner = Inspections::default();
        owner.originals.push(Original {
            scope,
            generation: 1,
            request,
            handle: None,
            terminal: true,
            blocked: false,
            adoptable: true,
            status: "awaiting current".into(),
            adopted: Some(inspection.clone()),
            evidence: None,
            reader,
            received_current: false,
            reading_retired: false,
            observed_revision: None,
            observed_snapshot: None,
            observe_until: AwakeDeadline::after(Duration::from_secs(30)),
        });
        let mut snapshots = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        owner.reconcile(3, Some(&service), &snapshots, &snapshots);
        assert!(
            !owner.originals[0].received_current,
            "baseline is not this request's reply"
        );
        assert!(owner.originals[0].reader.reading().unwrap().last_good);
        snapshot.revision += 1;
        snapshot
            .conversation
            .subagent_observation
            .inspections
            .push_back(inspection.as_ref().clone());
        snapshots.insert(snapshot.key.clone(), Arc::new(snapshot.clone()));
        // Even a matching reply on the aggregate cannot settle an inspection.
        assert!(!owner.reconcile(3, Some(&service), &snapshots, &HashMap::new()));
        assert!(!owner.originals[0].received_current);
        let mut wrong_lease = snapshot.clone();
        wrong_lease.generation = Some(999);
        let stale = HashMap::from([(snapshot.key.clone(), Arc::new(wrong_lease))]);
        assert!(!owner.reconcile(3, Some(&service), &snapshots, &stale));
        assert!(!owner.originals[0].received_current);
        assert!(owner.reconcile(3, Some(&service), &snapshots, &snapshots));
        assert!(owner.originals[0].received_current);
        assert!(!owner.originals[0].reader.reading().unwrap().last_good);
        owner.originals[0].reading_retired = true;
        owner.originals[0].reader = Reader::default();
        owner.originals[0].received_current = false;
        snapshot.revision += 1;
        snapshots.insert(snapshot.key.clone(), Arc::new(snapshot));
        owner.reconcile(3, Some(&service), &snapshots, &snapshots);
        assert!(owner.originals[0].reader.reading().is_none());
        assert!(!owner.originals[0].received_current);
    }

    #[test]
    fn locale_before_first_submit_is_inherited_by_new_and_refresh_readers() {
        use crate::controller::sync::workspace::client::tests::CommandBackend;
        let backend = CommandBackend::new(4);
        let handle: BackendHandle = backend.clone();
        let mut snapshot =
            crate::controller::input::drafts::composer::test_snapshot(&backend.session("parent"));
        let observation = &mut snapshot.conversation.subagent_observation;
        observation.connected = true;
        observation.snapshot = Some(serde_json::from_value(json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "coverage":{"complete":true,"modes":[],"limitations":[]},
        "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
            "kind":"agent","label":"child","state":"running","children":[]}],
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0}
    })).unwrap());
        let target = serde_json::from_value(json!({
        "ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"
    })).unwrap();
        let scope = InspectionScope::capture(3, &backend.service, &snapshot).unwrap();
        let mut owner = Inspections::default();
        owner.set_locale(SupportedLocale::ZhCn);
        owner
            .submit(
                &handle,
                3,
                &snapshot,
                InspectionIntent {
                    scope: scope.clone(),
                    target,
                    generation: 0,
                },
            )
            .unwrap();
        assert!(
            !owner.originals[0].reader.set_locale(SupportedLocale::ZhCn),
            "a reader born after locale application must already be localized"
        );
        let request = owner.originals[0].request.clone();
        let admitted = backend.try_next().unwrap();
        admitted
            .completion
            .complete(Ok(CommandResult::ObservationInspectionDispatched {
                lease: scope.lease.clone(),
                request: request.clone(),
            }))
            .unwrap();
        assert!(owner.tick());
        let reply = serde_json::from_value(json!({
        "kind":"morino.subagents.inspect-reply","version":1,"requestId":request.request_id,"revision":1,
        "target":request.target,
        "fields":{"task":"absent","transcript":"available","output":"absent"},
        "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
        "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[]}
    })).unwrap();
        snapshot
            .conversation
            .subagent_observation
            .inspections
            .push_back(ObservationInspection {
                reply,
                history: None,
                source: "correlated fixture".into(),
            });
        let snapshots = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        owner.reconcile(3, Some(&backend.service), &snapshots, &snapshots);
        assert!(owner.originals[0].received_current);
        let before = owner.originals[0].reader.reading().unwrap();
        owner
            .submit(
                &handle,
                3,
                &snapshot,
                InspectionIntent {
                    scope,
                    target: request.target,
                    generation: owner.generation,
                },
            )
            .unwrap();
        assert!(owner.originals[0].reading_retired);
        assert!(owner.originals[0].reader.reading().is_none());
        assert!(!owner.originals[0].reader.set_locale(SupportedLocale::ZhCn));
        assert!(!owner.originals[1].reader.set_locale(SupportedLocale::ZhCn));
        let carried = owner.originals[1].reader.reading().unwrap();
        assert!(carried.last_good);
        assert!(Arc::ptr_eq(&before.rows, &carried.rows));
    }

    #[test]
    fn withdrawal_revokes_adoption_but_keeps_unsettled_originals() {
        let (service, snapshot) = fixture();
        let scope = InspectionScope::capture(3, &service, &snapshot).unwrap();
        let mut owner = Inspections::default();
        owner.originals.push(Original {
            scope: scope.clone(),
            generation: 1,
            request: ObservationInspectRequest {
                request_id: "request".into(),
                target: serde_json::from_value(json!({
                    "ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run",
                    "nodeId":"node","epoch":"epoch"
                }))
                .unwrap(),
                limit: 200,
            },
            handle: None,
            terminal: false,
            blocked: false,
            adoptable: true,
            status: "awaiting".into(),
            adopted: None,
            evidence: None,
            reader: Reader::default(),
            received_current: false,
            reading_retired: false,
            observed_revision: None,
            observed_snapshot: None,
            observe_until: AwakeDeadline::after(Duration::from_secs(30)),
        });
        owner.errors.insert(
            snapshot.key.clone(),
            (
                InspectionIntent {
                    scope,
                    target: owner.originals[0].request.target.clone(),
                    generation: 1,
                },
                "refused".into(),
            ),
        );
        owner.withdraw();
        assert!(owner.errors.is_empty());
        assert!(!owner.originals[0].adoptable);
        // The original is still not terminal: withdrawal is not settlement.
        assert!(!owner.is_settled());
        assert_eq!(owner.originals.len(), 1);
    }

    #[test]
    fn correlated_reply_without_transcript_revision_bump_is_adopted() {
        let (service, mut snapshot) = fixture();
        let observed = &mut snapshot.conversation.subagent_observation;
        observed.connected = true;
        observed.snapshot = Some(serde_json::from_value(json!({
            "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
            "coverage":{"complete":true,"modes":[],"limitations":[]},
            "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
                "kind":"agent","label":"child","state":"running","children":[]}],
            "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0}
        })).unwrap());
        let reply = serde_json::from_value(json!({
            "kind":"morino.subagents.inspect-reply","version":1,"requestId":"request","revision":1,
            "target":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"},
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[]}
        })).unwrap();
        let scope = InspectionScope::capture(3, &service, &snapshot).unwrap();
        let request = ObservationInspectRequest {
            request_id: "request".into(),
            target: serde_json::from_value(json!({
                "ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run",
                "nodeId":"node","epoch":"epoch"
            }))
            .unwrap(),
            limit: 200,
        };
        let mut owner = Inspections::default();
        owner.originals.push(Original {
            scope,
            generation: 1,
            request,
            handle: None,
            terminal: true,
            blocked: false,
            adoptable: true,
            status: "awaiting".into(),
            adopted: None,
            evidence: None,
            reader: Reader::default(),
            received_current: false,
            reading_retired: false,
            observed_revision: None,
            observed_snapshot: None,
            observe_until: AwakeDeadline::after(Duration::from_secs(30)),
        });
        let baseline = Arc::new(snapshot.clone());
        let map = HashMap::from([(snapshot.key.clone(), baseline)]);
        assert!(!owner.reconcile(3, Some(&service), &map, &map));
        assert!(!owner.originals[0].received_current);

        // New Arc with the SAME transcript revision carries the reply.
        snapshot
            .conversation
            .subagent_observation
            .inspections
            .push_back(ObservationInspection {
                reply,
                history: None,
                source: "correlated without revision bump".into(),
            });
        let updated = Arc::new(snapshot.clone());
        let map2 = HashMap::from([(snapshot.key.clone(), updated)]);
        assert!(owner.reconcile(3, Some(&service), &map2, &map2));
        assert!(owner.originals[0].received_current);
    }

    #[test]
    fn prunes_superseded_terminal_originals_and_stale_errors_without_exceeding_capacity() {
        use crate::controller::sync::workspace::client::tests::CommandBackend;
        let backend = CommandBackend::new(4);
        let handle: BackendHandle = backend.clone();
        let mut snapshot =
            crate::controller::input::drafts::composer::test_snapshot(&backend.session("parent"));
        let observation = &mut snapshot.conversation.subagent_observation;
        observation.connected = true;
        observation.snapshot = Some(serde_json::from_value(json!({
            "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
            "coverage":{"complete":true,"modes":[],"limitations":[]},
            "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
                "kind":"agent","label":"child","state":"running","children":[]}],
            "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0}
        })).unwrap());
        let target: ObservationTarget =
            serde_json::from_value(json!({
            "ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node","epoch":"epoch"
        })).unwrap();
        let scope = InspectionScope::capture(3, &backend.service, &snapshot).unwrap();
        let mut owner = Inspections::default();

        // Stale errors for removed sessions are pruned during reconcile.
        let removed_session = backend.session("removed");
        owner.errors.insert(
            removed_session,
            (
                InspectionIntent {
                    scope: scope.clone(),
                    target: target.clone(),
                    generation: 0,
                },
                "stale".into(),
            ),
        );
        let live_map = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        owner.reconcile(3, Some(&backend.service), &live_map, &live_map);
        assert!(owner.errors.is_empty());

        for step in 0..270_u64 {
            owner
                .submit(
                    &handle,
                    3,
                    &snapshot,
                    InspectionIntent {
                        scope: scope.clone(),
                        target: target.clone(),
                        generation: step,
                    },
                )
                .unwrap();
            let request = owner.originals.last().unwrap().request.clone();
            let admitted = backend.try_next().unwrap();
            admitted
                .completion
                .complete(Ok(CommandResult::ObservationInspectionDispatched {
                    lease: scope.lease.clone(),
                    request: request.clone(),
                }))
                .unwrap();
            assert!(owner.tick());
            let reply = serde_json::from_value(json!({
                "kind":"morino.subagents.inspect-reply","version":1,"requestId":request.request_id,"revision":step + 1,
                "target":request.target,
                "fields":{"task":"absent","transcript":"available","output":"absent"},
                "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
                "stream":{"attempt":"attempt","sequence":step + 1,"sessionId":"child","messages":[]}
            })).unwrap();
            snapshot
                .conversation
                .subagent_observation
                .inspections
                .push_back(ObservationInspection {
                    reply,
                    history: None,
                    source: "fixture".into(),
                });
            snapshot.revision = step + 2;
            let map = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
            owner.reconcile(3, Some(&backend.service), &map, &map);
        }
        assert!(owner.originals.len() <= 2);
    }
}
