//! Retained request outcomes for one daemon epoch.
//!
//! A client may resend an operation after a lost `Result` frame. The ledger is
//! keyed by the connection origin and the protocol request id: a duplicate on
//! the same connection either attaches to the running operation or receives the
//! retained outcome, and it is never executed again. Origins keep two clients
//! that both count from sequence one from replaying each other's outcomes.
use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::Duration,
};

use octarium_api::requests::RequestPhase;
use octarium_protocol::RequestId;
use octarium_sync::PoisonExt;
use tokio::sync::oneshot;

/// Operations retained per daemon epoch. Older completed outcomes are evicted
/// first; a full ledger refuses new work instead of dropping a live operation.
pub const LEDGER_CAPACITY: usize = 4096;
const MAX_ATTACHED_WAITERS: usize = 64;

/// How long a duplicate waits for a running operation before giving up.
pub const ATTACH_TIMEOUT: Duration = Duration::from_secs(120);

/// The business shape of an admitted operation, retained with its outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkKind {
    Query,
    HistoryPage,
    ViewportVerification,
    Command,
    Control,
}

/// One retained entry as seen by `request.outcome`.
pub enum Retained {
    Pending(RequestPhase),
    Completed(serde_json::Value, WorkKind),
    TransientCompleted,
}

/// What the caller learns when it presents a request id.
pub enum Admission {
    /// This id has not been seen: execute the operation.
    Fresh,
    /// The operation is running; wait for its retained outcome.
    Attached(oneshot::Receiver<serde_json::Value>),
    /// A same-lane history reply will already arrive for this sequence.
    HistoryInProgress,
    /// The operation already finished; replay this outcome.
    Completed(serde_json::Value, WorkKind),
    /// The ledger cannot retain another operation.
    Full,
    TransientCompleted,
}

enum Entry {
    TransientCompleted,
    Pending {
        waiters: Vec<oneshot::Sender<serde_json::Value>>,
        kind: WorkKind,
        phase: RequestPhase,
        api: Option<ApiRequest>,
    },
    Completed {
        value: serde_json::Value,
        kind: WorkKind,
        api: Option<ApiRequest>,
    },
}

#[derive(Clone)]
struct ApiRequest {
    external: octarium_api::RequestId,
    workspace: octarium_api::WorkspaceKey,
    internal: octarium_api::RequestId,
}

pub struct Ledger {
    inner: Mutex<Inner>,
}

struct Inner {
    entries: HashMap<(u64, RequestId), Entry>,
    order: VecDeque<(u64, RequestId)>,
}

impl Ledger {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                order: VecDeque::new(),
            }),
        }
    }

    /// Admit one request id. Mutating operations must only run on `Fresh`.
    pub fn begin(&self, origin: u64, id: &RequestId, kind: WorkKind) -> Admission {
        let mut inner = self.inner.lock_or_recover();
        let key = (origin, id.clone());
        match inner.entries.get_mut(&key) {
            Some(Entry::TransientCompleted) => return Admission::TransientCompleted,
            Some(Entry::Completed { value, kind, .. }) => {
                return Admission::Completed(value.clone(), *kind);
            }
            Some(Entry::Pending {
                kind: WorkKind::HistoryPage | WorkKind::ViewportVerification,
                ..
            }) => return Admission::HistoryInProgress,
            Some(Entry::Pending { waiters, .. }) => {
                if waiters.len() >= MAX_ATTACHED_WAITERS {
                    return Admission::Full;
                }
                let (sender, receiver) = oneshot::channel();
                waiters.push(sender);
                return Admission::Attached(receiver);
            }
            None => {}
        }
        if inner.entries.len() >= LEDGER_CAPACITY && !inner.evict_completed() {
            return Admission::Full;
        }
        inner.entries.insert(
            key.clone(),
            Entry::Pending {
                waiters: Vec::new(),
                kind,
                phase: RequestPhase::Executing,
                api: None,
            },
        );
        inner.order.push_back(key);
        Admission::Fresh
    }

    /// Authority -> ledger -> grant registry is the lock order. Failure to
    /// reserve a grant commits neither the id tombstone nor the attach sequence.
    /// Successful ids are never evicted while their origin lives. ALL repeats,
    /// including repeats with different arguments/operation, are refused rather
    /// than replayed; no secret or argument fingerprint needs retaining.
    pub fn transient<T>(
        &self,
        origin: u64,
        id: &RequestId,
        issue: impl FnOnce() -> Result<T, octarium_wire::error::WireBackendError>,
    ) -> Result<T, octarium_wire::error::WireBackendError> {
        use octarium_wire::error::{WireBackendError, WireErrorCode};
        let mut inner = self.inner.lock_or_recover();
        let key = (origin, id.clone());
        if inner.entries.contains_key(&key) {
            return Err(WireBackendError::new(
                WireErrorCode::ResultNotRetained,
                "output attach id cannot be reused, including with changed arguments",
            ));
        }
        if inner.entries.len() >= LEDGER_CAPACITY && !inner.evict_completed() {
            return Err(WireBackendError::new(
                WireErrorCode::QueueFull,
                "request ledger full",
            ));
        }
        let result = issue()?;
        inner.entries.insert(key, Entry::TransientCompleted);
        Ok(result)
    }

    /// Read the retained state without admitting another execution.
    pub fn outcome(&self, origin: u64, id: &RequestId) -> Option<Retained> {
        let inner = self.inner.lock_or_recover();
        match inner.entries.get(&(origin, id.clone()))? {
            Entry::TransientCompleted => Some(Retained::TransientCompleted),
            Entry::Pending { phase, .. } => Some(Retained::Pending(*phase)),
            Entry::Completed { value, kind, .. } => Some(Retained::Completed(value.clone(), *kind)),
        }
    }

    /// Associate the public observer with the backend request without adding
    /// another retention table. Disconnect and bounded eviction retire both.
    pub fn bind_api(
        &self,
        origin: u64,
        id: &RequestId,
        external: octarium_api::RequestId,
        workspace: octarium_api::WorkspaceKey,
        internal: octarium_api::RequestId,
    ) {
        let mut inner = self.inner.lock_or_recover();
        if let Some(Entry::Pending { api, .. }) = inner.entries.get_mut(&(origin, id.clone())) {
            *api = Some(ApiRequest {
                external,
                workspace,
                internal,
            });
        }
    }

    pub fn resolve_api(
        &self,
        origin: u64,
        external: &octarium_api::RequestId,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<octarium_api::RequestId> {
        let inner = self.inner.lock_or_recover();
        inner.entries.iter().find_map(|((owner, _), entry)| {
            let api = match entry {
                Entry::Pending { api, .. } | Entry::Completed { api, .. } => api.as_ref()?,
                Entry::TransientCompleted => return None,
            };
            (*owner == origin && &api.external == external && &api.workspace == workspace)
                .then(|| api.internal.clone())
        })
    }

    pub fn external_api(
        &self,
        origin: u64,
        internal: &octarium_api::RequestId,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<octarium_api::RequestId> {
        let inner = self.inner.lock_or_recover();
        inner.entries.iter().find_map(|((owner, _), entry)| {
            let api = match entry {
                Entry::Pending { api, .. } | Entry::Completed { api, .. } => api.as_ref()?,
                Entry::TransientCompleted => return None,
            };
            (*owner == origin && &api.internal == internal && &api.workspace == workspace)
                .then(|| api.external.clone())
        })
    }

    /// Retain a terminal outcome and wake attached duplicates.
    ///
    /// An outcome is only retained while its origin still has the ledger entry.
    /// Releasing a disconnected origin removes pending work, and a late finish
    /// from that origin's executor must not recreate a retained entry.
    pub fn finish(&self, origin: u64, id: &RequestId, outcome: serde_json::Value) {
        let waiters = {
            let mut inner = self.inner.lock_or_recover();
            let key = (origin, id.clone());
            let waiters = match inner.entries.get_mut(&key) {
                Some(Entry::Pending { waiters, .. }) => std::mem::take(waiters),
                Some(Entry::Completed { .. }) => Vec::new(),
                Some(Entry::TransientCompleted) => return,
                None => return,
            };
            let kind = match inner.entries.get(&key) {
                Some(Entry::Pending { kind, .. }) => *kind,
                Some(Entry::Completed { kind, .. }) => *kind,
                None | Some(Entry::TransientCompleted) => return,
            };
            let api = match inner.entries.get(&key) {
                Some(Entry::Pending { api, .. } | Entry::Completed { api, .. }) => api.clone(),
                None | Some(Entry::TransientCompleted) => return,
            };
            inner.entries.insert(
                key,
                Entry::Completed {
                    value: outcome.clone(),
                    kind,
                    api,
                },
            );
            waiters
        };
        for waiter in waiters {
            let _ = waiter.send(outcome.clone());
        }
    }

    /// Release a request id whose operation never ran.
    pub fn abandon(&self, origin: u64, id: &RequestId) {
        let mut inner = self.inner.lock_or_recover();
        let key = (origin, id.clone());
        inner.entries.remove(&key);
        inner.order.retain(|entry| entry != &key);
    }

    /// Release every retained and pending entry owned by a closed connection.
    ///
    /// Origins are never reused, so neither a completed outcome nor a pending
    /// duplicate can be replayed after the connection goes away. Dropping the
    /// pending waiters wakes any duplicate that was still attached.
    pub fn release_origin(&self, origin: u64) {
        let mut inner = self.inner.lock_or_recover();
        inner.entries.retain(|(owner, _), _| *owner != origin);
        inner.order.retain(|(owner, _)| *owner != origin);
    }
}

impl Inner {
    fn evict_completed(&mut self) -> bool {
        let victim = self
            .order
            .iter()
            .find(|key| matches!(self.entries.get(*key), Some(Entry::Completed { .. })));
        match victim.cloned() {
            Some(id) => {
                self.entries.remove(&id);
                self.order.retain(|entry| entry != &id);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_protocol::{Epoch, RequestId};

    use super::*;

    fn id(sequence: u64) -> RequestId {
        RequestId::new("backend", Epoch(7), sequence)
    }

    #[test]
    fn transient_reservation_is_atomic_nonsecret_and_never_capacity_evicted() {
        use octarium_wire::error::{WireBackendError, WireErrorCode};
        let ledger = Ledger::new();
        let fail = ledger.transient::<()>(7, &id(1), || {
            Err(WireBackendError::new(WireErrorCode::QueueFull, "quota"))
        });
        assert!(fail.is_err());
        assert!(ledger.outcome(7, &id(1)).is_none());
        for seq in 1..=LEDGER_CAPACITY as u64 {
            ledger.transient(7, &id(seq), || Ok(())).unwrap();
        }
        assert!(matches!(
            ledger.begin(7, &id(1), WorkKind::Command),
            Admission::TransientCompleted
        ));
        assert!(matches!(
            ledger.outcome(7, &id(1)),
            Some(Retained::TransientCompleted)
        ));
        let repeat = ledger.transient(7, &id(1), || -> Result<(), WireBackendError> {
            panic!("duplicate executed")
        });
        assert_eq!(repeat.unwrap_err().code, WireErrorCode::ResultNotRetained);
        assert!(matches!(
            ledger.begin(7, &id(5000), WorkKind::Query),
            Admission::Full
        ));
        ledger.release_origin(7);
        ledger.transient(8, &id(1), || Ok(())).unwrap();
    }

    #[test]
    fn duplicate_completed_request_replays_without_execution() {
        let ledger = Ledger::new();
        assert!(matches!(
            ledger.begin(7, &id(1), WorkKind::Query),
            Admission::Fresh
        ));
        ledger.finish(7, &id(1), serde_json::json!({"done": true}));
        match ledger.begin(7, &id(1), WorkKind::Query) {
            Admission::Completed(value, _) => assert_eq!(value, serde_json::json!({"done": true})),
            _ => panic!("a retained outcome must replay"),
        }
    }

    #[test]
    fn another_origin_never_replays_this_origins_outcome() {
        let ledger = Ledger::new();
        assert!(matches!(
            ledger.begin(7, &id(3), WorkKind::Query),
            Admission::Fresh
        ));
        ledger.finish(7, &id(3), serde_json::json!({"origin": 7}));
        assert!(
            matches!(ledger.begin(8, &id(3), WorkKind::Query), Admission::Fresh),
            "two clients that both number from one must not share outcomes"
        );
    }

    #[test]
    fn duplicate_history_page_does_not_attach_a_second_reply() {
        let ledger = Ledger::new();
        let id = id(12);
        assert!(matches!(
            ledger.begin(7, &id, WorkKind::HistoryPage),
            Admission::Fresh
        ));
        assert!(matches!(
            ledger.begin(7, &id, WorkKind::HistoryPage),
            Admission::HistoryInProgress
        ));
        let receipt =
            serde_json::json!({"status": "failed", "error": {"code": "result_not_retained"}});
        ledger.finish(7, &id, receipt.clone());
        assert!(
            matches!(ledger.begin(7, &id, WorkKind::HistoryPage), Admission::Completed(value, WorkKind::HistoryPage) if value == receipt)
        );
        assert!(matches!(
            ledger.begin(8, &id, WorkKind::HistoryPage),
            Admission::Fresh
        ));
    }

    #[test]
    fn releasing_an_origin_drops_pending_and_completed_retention() {
        let ledger = Ledger::new();
        assert!(matches!(
            ledger.begin(7, &id(4), WorkKind::Command),
            Admission::Fresh
        ));
        ledger.finish(7, &id(5), serde_json::json!({"done": true}));
        ledger.release_origin(7);
        // A worker that finishes after the disconnect cannot recreate the
        // released pending entry.
        ledger.finish(7, &id(4), serde_json::json!({"late": true}));
        assert!(matches!(
            ledger.begin(7, &id(4), WorkKind::Command),
            Admission::Fresh
        ));
        assert!(matches!(
            ledger.begin(7, &id(5), WorkKind::Command),
            Admission::Fresh
        ));
    }

    #[test]
    fn api_mapping_is_scoped_retained_and_retired_with_its_origin() {
        use octarium_api::{BackendId, ServiceId, WorkspaceKey};
        use octarium_domain::workspace::WorkspaceId;
        let service = ServiceId {
            backend: BackendId::parse("mapping").unwrap(),
            epoch: 7,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::parse("one").unwrap(),
        };
        let other_workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::parse("two").unwrap(),
        };
        let external = octarium_api::RequestId {
            service: service.clone(),
            sequence: 3,
        };
        let internal = octarium_api::RequestId {
            service,
            sequence: 41,
        };
        let ledger = Ledger::new();
        assert!(matches!(
            ledger.begin(7, &id(3), WorkKind::Command),
            Admission::Fresh
        ));
        ledger.bind_api(
            7,
            &id(3),
            external.clone(),
            workspace.clone(),
            internal.clone(),
        );
        assert_eq!(
            ledger.resolve_api(7, &external, &workspace),
            Some(internal.clone())
        );
        assert_eq!(
            ledger.external_api(7, &internal, &workspace),
            Some(external.clone())
        );
        assert!(ledger.resolve_api(8, &external, &workspace).is_none());
        assert!(ledger.external_api(8, &internal, &workspace).is_none());
        assert!(ledger.resolve_api(7, &external, &other_workspace).is_none());
        assert!(
            ledger
                .external_api(7, &internal, &other_workspace)
                .is_none()
        );
        let mut foreign_epoch = external.clone();
        foreign_epoch.service.epoch += 1;
        assert!(ledger.resolve_api(7, &foreign_epoch, &workspace).is_none());
        ledger.finish(7, &id(3), serde_json::json!({"done": true}));
        assert_eq!(
            ledger.external_api(7, &internal, &workspace),
            Some(external.clone())
        );
        ledger.release_origin(7);
        ledger.finish(7, &id(3), serde_json::json!({"late": true}));
        assert!(ledger.resolve_api(7, &external, &workspace).is_none());
        assert!(ledger.external_api(7, &internal, &workspace).is_none());
    }

    #[test]
    fn duplicate_attachments_remain_bounded_even_when_receivers_are_dropped() {
        let ledger = Ledger::new();
        assert!(matches!(
            ledger.begin(7, &id(2), WorkKind::Command),
            Admission::Fresh
        ));
        for _ in 0..MAX_ATTACHED_WAITERS {
            assert!(matches!(
                ledger.begin(7, &id(2), WorkKind::Command),
                Admission::Attached(_)
            ));
        }
        assert!(matches!(
            ledger.begin(7, &id(2), WorkKind::Command),
            Admission::Full
        ));
        ledger.finish(7, &id(2), serde_json::json!({"done": true}));
        assert!(matches!(
            ledger.begin(7, &id(2), WorkKind::Command),
            Admission::Completed(..)
        ));
    }

    #[test]
    fn duplicate_pending_request_attaches() {
        let ledger = Ledger::new();
        assert!(matches!(
            ledger.begin(7, &id(2), WorkKind::Command),
            Admission::Fresh
        ));
        let mut receiver = match ledger.begin(7, &id(2), WorkKind::Command) {
            Admission::Attached(receiver) => receiver,
            _ => panic!("a running operation must accept an attachment"),
        };
        ledger.finish(7, &id(2), serde_json::json!({"done": true}));
        assert_eq!(
            receiver.try_recv().expect("attached result"),
            serde_json::json!({"done": true})
        );
        assert!(matches!(
            ledger.begin(7, &id(2), WorkKind::Command),
            Admission::Completed(..)
        ));
    }
}
