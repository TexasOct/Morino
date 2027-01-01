//! Backend-owned notification engine with deduplication, startup
//! reconciliation, retention pruning, and degradable journal persistence.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use morino_api::{
    BackendError, ServiceId, Wake,
    events::{Bootstrap, EventHub},
    notifications::{
        NotificationBaseline, NotificationCommandOutcome, NotificationDelta, NotificationError,
        NotificationIntent, NotificationSink,
    },
};
use morino_domain::notification::{
    NotificationDisposition, NotificationId, NotificationKey, NotificationProducer,
    NotificationRecord, NotificationResolution,
};
use morino_store::notifications::{
    NotificationJournal, NotificationJournalDocument, prune_records,
};
use morino_sync::PoisonExt;

use crate::SUBSCRIPTION_CAPACITY;

const PERSIST_DEBOUNCE: Duration = Duration::from_millis(200);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

struct EngineState {
    next_seq: u64,
    records: Vec<NotificationRecord>,
    index: HashMap<(NotificationProducer, String), usize>,
    reconciled_producers: HashSet<String>,
    push_registrations: Vec<morino_domain::notification::PushRegistration>,
    last_journal_error: Option<String>,
}

impl EngineState {
    fn from_doc(doc: NotificationJournalDocument) -> Self {
        let mut index = HashMap::with_capacity(doc.records.len());
        for (idx, record) in doc.records.iter().enumerate() {
            index.insert(
                (record.key.producer.clone(), record.key.dedupe_key.clone()),
                idx,
            );
        }
        let max_seen = doc
            .records
            .iter()
            .filter_map(|r| r.id.as_str().strip_prefix("n-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        Self {
            next_seq: doc.next_seq.max(max_seen.saturating_add(1)).max(1),
            records: doc.records,
            index,
            reconciled_producers: HashSet::new(),
            push_registrations: doc.push_registrations,
            last_journal_error: None,
        }
    }

    fn rebuild_index(&mut self) {
        self.index.clear();
        for (idx, record) in self.records.iter().enumerate() {
            self.index.insert(
                (record.key.producer.clone(), record.key.dedupe_key.clone()),
                idx,
            );
        }
    }

    fn to_doc(&self, backend_id: &str) -> NotificationJournalDocument {
        NotificationJournalDocument {
            schema_version: morino_store::notifications::NOTIFICATION_JOURNAL_SCHEMA_VERSION,
            backend_id: backend_id.to_owned(),
            next_seq: self.next_seq,
            records: self.records.clone(),
            push_registrations: self.push_registrations.clone(),
        }
    }

    fn is_visible(&self, record: &NotificationRecord, current_epoch: u128) -> bool {
        if record.disposition == NotificationDisposition::Task
            && !record.is_resolved()
            && record.service_epoch != current_epoch
            && !self
                .reconciled_producers
                .contains(record.key.producer.as_str())
        {
            return false;
        }
        true
    }

    fn visible_baseline(&self, service: &ServiceId) -> NotificationBaseline {
        let mut records: Vec<NotificationRecord> = self
            .records
            .iter()
            .filter(|record| self.is_visible(record, service.epoch))
            .cloned()
            .collect();
        records.sort_by(|a, b| {
            b.is_pending_task()
                .cmp(&a.is_pending_task())
                .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
                .then_with(|| b.revision.cmp(&a.revision))
        });
        let unread_count = records
            .iter()
            .filter(|r| !r.is_read() && !r.is_resolved())
            .count();
        let pending_count = records.iter().filter(|r| r.is_pending_task()).count();
        NotificationBaseline {
            backend: service.backend.clone(),
            service_epoch: service.epoch,
            records,
            unread_count,
            pending_count,
        }
    }
}

struct PersistState {
    dirty: bool,
    stop: bool,
}

struct PersistWorker {
    signal: Arc<(Mutex<PersistState>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl PersistWorker {
    fn start(
        service: ServiceId,
        journal: NotificationJournal,
        state: Arc<Mutex<EngineState>>,
    ) -> Self {
        let signal = Arc::new((
            Mutex::new(PersistState {
                dirty: false,
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_signal = Arc::clone(&signal);
        let handle = thread::Builder::new()
            .name("morino-notifications-journal".to_owned())
            .spawn(move || {
                let (lock, condvar) = &*worker_signal;
                loop {
                    let should_flush = {
                        let mut guard = lock.lock_or_recover();
                        while !guard.dirty && !guard.stop {
                            guard = condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        if guard.dirty && !guard.stop {
                            let (next, _) = condvar
                                .wait_timeout(guard, PERSIST_DEBOUNCE)
                                .unwrap_or_else(|e| e.into_inner());
                            guard = next;
                        }
                        let flush = guard.dirty;
                        guard.dirty = false;
                        let stopping = guard.stop;
                        if !flush && stopping {
                            break;
                        }
                        flush
                    };
                    if should_flush {
                        let doc = state
                            .lock_or_recover()
                            .to_doc(service.backend.as_str());
                        if let Err(err) = journal.save(&doc) {
                            eprintln!("morino-daemon notification journal write failed: {err}");
                            state.lock_or_recover().last_journal_error = Some(err);
                        }
                    }
                }
            })
            .ok();
        Self {
            signal,
            thread: Mutex::new(handle),
        }
    }

    fn mark_dirty(&self) {
        let (lock, condvar) = &*self.signal;
        let mut guard = lock.lock_or_recover();
        guard.dirty = true;
        condvar.notify_one();
    }

    fn shutdown(&self) {
        let (lock, condvar) = &*self.signal;
        {
            let mut guard = lock.lock_or_recover();
            guard.stop = true;
            condvar.notify_one();
        }
        let handle = self.thread.lock_or_recover().take();
        if let Some(handle) = handle {
            let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);
            let _ = thread::Builder::new()
                .name("morino-notifications-join".to_owned())
                .spawn(move || {
                    let _ = handle.join();
                    let _ = done_tx.send(());
                });
            let _ = done_rx.recv_timeout(SHUTDOWN_TIMEOUT);
        }
    }
}

/// Process-wide backend notification service.
pub struct NotificationService {
    service: ServiceId,
    state: Arc<Mutex<EngineState>>,
    hub: EventHub<NotificationBaseline, NotificationDelta>,
    persist: Option<PersistWorker>,
    stopped: AtomicBool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl NotificationService {
    /// Opens the notification service backed by an optional private journal
    /// directory. Journal errors degrade to in-memory mode instead of failing
    /// daemon startup.
    pub fn open(service: ServiceId, journal_dir: Option<PathBuf>) -> Arc<Self> {
        let mut journal_error = None;
        let (initial_doc, opened_journal) = match journal_dir {
            Some(dir) => match NotificationJournal::open(dir, service.backend.as_str().to_owned()) {
                Ok(journal) => match journal.load() {
                    Ok(Some(doc)) => (doc, Some(journal)),
                    Ok(None) => (
                        NotificationJournalDocument::empty(service.backend.as_str().to_owned()),
                        Some(journal),
                    ),
                    Err(err) => {
                        eprintln!(
                            "morino-daemon notification journal unreadable; continuing in memory: {err}"
                        );
                        journal_error = Some(err);
                        (
                            NotificationJournalDocument::empty(service.backend.as_str().to_owned()),
                            Some(journal),
                        )
                    }
                },
                Err(err) => {
                    eprintln!(
                        "morino-daemon notification journal unavailable; continuing in memory: {err}"
                    );
                    journal_error = Some(err);
                    (
                        NotificationJournalDocument::empty(service.backend.as_str().to_owned()),
                        None,
                    )
                }
            },
            None => (
                NotificationJournalDocument::empty(service.backend.as_str().to_owned()),
                None,
            ),
        };

        let mut engine = EngineState::from_doc(initial_doc);
        engine.last_journal_error = journal_error;
        let baseline = engine.visible_baseline(&service);
        let state = Arc::new(Mutex::new(engine));
        let hub = EventHub::new(service.clone(), baseline);
        let persist = opened_journal
            .map(|journal| PersistWorker::start(service.clone(), journal, Arc::clone(&state)));

        Arc::new(Self {
            service,
            state,
            hub,
            persist,
            stopped: AtomicBool::new(false),
        })
    }

    pub fn service_id(&self) -> &ServiceId {
        &self.service
    }

    pub fn last_journal_error(&self) -> Option<String> {
        self.state.lock_or_recover().last_journal_error.clone()
    }

    /// Subscribes to baseline + delta updates. Baselines never mark records deliverable.
    pub fn subscribe(
        &self,
        wake: Option<Wake>,
    ) -> Result<Bootstrap<NotificationBaseline, NotificationDelta>, BackendError> {
        self.hub.snapshot_subscribe(
            std::num::NonZeroUsize::new(SUBSCRIPTION_CAPACITY).expect("non-zero capacity"),
            wake,
        )
    }

    pub fn baseline(&self) -> NotificationBaseline {
        self.state.lock_or_recover().visible_baseline(&self.service)
    }

    /// Reconciles prior-epoch unresolved `Task` records for `producer`.
    /// Until called, prior-epoch tasks for `producer` are hidden from baselines.
    pub fn reconcile(&self, producer: &str, active_dedupe_keys: &HashSet<String>) -> usize {
        let now = now_ms();
        let (deltas, next_baseline, reconciled_count) = {
            let mut state = self.state.lock_or_recover();
            let mut deltas = Vec::new();
            let mut count = 0usize;
            for record in &mut state.records {
                if record.key.producer.as_str() == producer
                    && record.disposition == NotificationDisposition::Task
                    && !record.is_resolved()
                    && record.service_epoch != self.service.epoch
                    && !active_dedupe_keys.contains(&record.key.dedupe_key)
                {
                    record.resolved_at_ms = Some(now);
                    record.resolution = Some(NotificationResolution::ReconciledStale);
                    record.updated_at_ms = now;
                    record.revision = record.revision.saturating_add(1);
                    deltas.push(NotificationDelta::Resolved {
                        id: record.id.clone(),
                        revision: record.revision,
                        resolved_at_ms: now,
                        resolution: NotificationResolution::ReconciledStale,
                    });
                    count += 1;
                }
            }
            state.reconciled_producers.insert(producer.to_owned());
            let pruned = prune_records(&mut state.records, now);
            if !pruned.is_empty() {
                state.rebuild_index();
                deltas.push(NotificationDelta::Pruned { ids: pruned });
            }
            let baseline = state.visible_baseline(&self.service);
            (deltas, baseline, count)
        };
        if !deltas.is_empty() {
            self.mark_dirty();
        }
        self.publish_deltas(next_baseline, deltas);
        reconciled_count
    }

    pub fn mark_read(
        &self,
        id: &NotificationId,
        read: bool,
    ) -> Result<NotificationCommandOutcome, NotificationError> {
        let now = now_ms();
        let (delta, next_baseline) = {
            let mut state = self.state.lock_or_recover();
            let Some(record) = state.records.iter_mut().find(|r| &r.id == id) else {
                return Err(NotificationError::NotFound);
            };
            let current = record.read_at_ms.is_some();
            if current == read {
                return Ok(NotificationCommandOutcome { changed: 0 });
            }
            record.read_at_ms = read.then_some(now);
            record.updated_at_ms = now;
            record.revision = record.revision.saturating_add(1);
            let delta = NotificationDelta::ReadChanged {
                id: record.id.clone(),
                revision: record.revision,
                read_at_ms: record.read_at_ms,
            };
            let baseline = state.visible_baseline(&self.service);
            (delta, baseline)
        };
        self.mark_dirty();
        self.publish_deltas(next_baseline, vec![delta]);
        Ok(NotificationCommandOutcome { changed: 1 })
    }

    pub fn mark_all_read(&self) -> NotificationCommandOutcome {
        let now = now_ms();
        let (deltas, next_baseline, changed) = {
            let mut state = self.state.lock_or_recover();
            let mut deltas = Vec::new();
            for idx in 0..state.records.len() {
                let visible = state.is_visible(&state.records[idx], self.service.epoch);
                let record = &mut state.records[idx];
                if visible && !record.is_read() && !record.is_resolved() {
                    record.read_at_ms = Some(now);
                    record.updated_at_ms = now;
                    record.revision = record.revision.saturating_add(1);
                    deltas.push(NotificationDelta::ReadChanged {
                        id: record.id.clone(),
                        revision: record.revision,
                        read_at_ms: record.read_at_ms,
                    });
                }
            }
            let changed = deltas.len();
            let baseline = state.visible_baseline(&self.service);
            (deltas, baseline, changed)
        };
        if changed > 0 {
            self.mark_dirty();
            self.publish_deltas(next_baseline, deltas);
        }
        NotificationCommandOutcome { changed }
    }

    pub fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(persist) = &self.persist {
            persist.shutdown();
        }
        let _ = self.hub.close();
    }

    fn mark_dirty(&self) {
        if let Some(persist) = &self.persist {
            persist.mark_dirty();
        }
    }

    fn publish_deltas(&self, baseline: NotificationBaseline, deltas: Vec<NotificationDelta>) {
        if deltas.is_empty() {
            return;
        }
        for delta in deltas {
            let snapshot = baseline.clone();
            let _ = self.hub.publish(|hub_baseline| {
                *hub_baseline = snapshot;
                delta
            });
        }
    }
}

impl NotificationSink for NotificationService {
    fn raise(&self, intent: NotificationIntent) -> Result<NotificationId, NotificationError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(NotificationError::Unavailable);
        }
        intent
            .validate()
            .map_err(NotificationError::InvalidIntent)?;
        let args = intent.args.sanitize();
        let now = now_ms();
        let key_tuple = (intent.key.producer.clone(), intent.key.dedupe_key.clone());

        let (id, deltas, next_baseline, dirty) = {
            let mut state = self.state.lock_or_recover();
            let mut deltas = Vec::new();
            let (id, changed) = if let Some(&idx) = state.index.get(&key_tuple) {
                let record = &mut state.records[idx];
                if record.is_resolved() {
                    // Reopen resolved logical condition with a fresh revision.
                    record.template = intent.template;
                    record.args = args;
                    record.severity = intent.severity;
                    record.disposition = intent.disposition;
                    record.target = intent.target;
                    record.service_epoch = self.service.epoch;
                    record.updated_at_ms = now;
                    record.revision = record.revision.saturating_add(1);
                    record.read_at_ms = None;
                    record.resolved_at_ms = None;
                    record.resolution = None;
                    deltas.push(NotificationDelta::Upsert {
                        record: record.clone(),
                        deliverable: true,
                    });
                    (record.id.clone(), true)
                } else if record.substantive_eq(
                    intent.template,
                    &args,
                    intent.severity,
                    intent.disposition,
                    &intent.target,
                ) {
                    (record.id.clone(), false)
                } else {
                    record.template = intent.template;
                    record.args = args;
                    record.severity = intent.severity;
                    record.disposition = intent.disposition;
                    record.target = intent.target;
                    record.service_epoch = self.service.epoch;
                    record.updated_at_ms = now;
                    record.revision = record.revision.saturating_add(1);
                    deltas.push(NotificationDelta::Upsert {
                        record: record.clone(),
                        deliverable: true,
                    });
                    (record.id.clone(), true)
                }
            } else {
                let seq = state.next_seq;
                state.next_seq = state.next_seq.saturating_add(1).max(1);
                let id = NotificationId::parse(format!("n-{seq}"))
                    .map_err(NotificationError::InvalidIntent)?;
                let record = NotificationRecord {
                    id: id.clone(),
                    key: intent.key,
                    template: intent.template,
                    args,
                    severity: intent.severity,
                    disposition: intent.disposition,
                    target: intent.target,
                    service_epoch: self.service.epoch,
                    created_at_ms: now,
                    updated_at_ms: now,
                    revision: 1,
                    read_at_ms: None,
                    resolved_at_ms: None,
                    resolution: None,
                };
                let idx = state.records.len();
                state.records.push(record.clone());
                state.index.insert(key_tuple, idx);
                deltas.push(NotificationDelta::Upsert {
                    record,
                    deliverable: true,
                });
                let pruned = prune_records(&mut state.records, now);
                if !pruned.is_empty() {
                    state.rebuild_index();
                    deltas.push(NotificationDelta::Pruned { ids: pruned });
                }
                (id, true)
            };
            let baseline = changed.then(|| state.visible_baseline(&self.service));
            (id, deltas, baseline, changed)
        };

        if dirty {
            self.mark_dirty();
            if let Some(baseline) = next_baseline {
                self.publish_deltas(baseline, deltas);
            }
        }
        Ok(id)
    }

    fn resolve(&self, key: NotificationKey, resolution: NotificationResolution) {
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let now = now_ms();
        let key_tuple = (key.producer, key.dedupe_key);
        let (delta, next_baseline) = {
            let mut state = self.state.lock_or_recover();
            let Some(&idx) = state.index.get(&key_tuple) else {
                return;
            };
            let record = &mut state.records[idx];
            if record.is_resolved() {
                return;
            }
            record.resolved_at_ms = Some(now);
            record.resolution = Some(resolution);
            record.updated_at_ms = now;
            record.revision = record.revision.saturating_add(1);
            let delta = NotificationDelta::Resolved {
                id: record.id.clone(),
                revision: record.revision,
                resolved_at_ms: now,
                resolution,
            };
            let baseline = state.visible_baseline(&self.service);
            (delta, baseline)
        };
        self.mark_dirty();
        self.publish_deltas(next_baseline, vec![delta]);
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, fs};

    use morino_api::{
        BackendId, ServiceId, SubscriptionPoll,
        notifications::{NotificationDelta, NotificationIntent, NotificationSink},
    };
    use morino_domain::{
        SessionId,
        notification::{
            NotificationArgs, NotificationDisposition, NotificationFocus, NotificationKey,
            NotificationProducer, NotificationResolution, NotificationResource,
            NotificationSeverity, NotificationTarget, NotificationTemplate,
        },
        workspace::WorkspaceId,
    };

    use super::NotificationService;

    fn service(backend: &str, epoch: u128) -> ServiceId {
        ServiceId {
            backend: BackendId::parse(backend).unwrap(),
            epoch,
        }
    }

    fn intent(
        dedupe: &str,
        template: NotificationTemplate,
        severity: NotificationSeverity,
        disposition: NotificationDisposition,
        summary: Option<&str>,
    ) -> NotificationIntent {
        NotificationIntent {
            key: NotificationKey::new(NotificationProducer::sessions(), dedupe).unwrap(),
            template,
            args: NotificationArgs {
                workspace_label: Some("Alpha".into()),
                session_label: Some("Fix".into()),
                summary: summary.map(str::to_owned),
                detail_code: None,
            },
            severity,
            disposition,
            target: NotificationTarget {
                workspace_id: WorkspaceId::parse("ws-1").unwrap(),
                resource: NotificationResource::Session {
                    session_id: SessionId::new("s-1"),
                },
                focus: (disposition == NotificationDisposition::Task).then(|| {
                    NotificationFocus::Permission {
                        request_id: "req-1".into(),
                    }
                }),
            },
        }
    }

    #[test]
    fn deduplicates_reopens_and_separates_read_from_resolved() {
        let svc = NotificationService::open(service("b1", 1), None);
        let sub = svc.subscribe(None).unwrap();

        let first = intent(
            "perm-1",
            NotificationTemplate::SessionPermissionNeeded,
            NotificationSeverity::Warning,
            NotificationDisposition::Task,
            None,
        );
        let id = svc.raise(first.clone()).unwrap();
        // Identical re-raise does not bump revision or publish a duplicate delta.
        let same_id = svc.raise(first.clone()).unwrap();
        assert_eq!(id, same_id);
        assert_eq!(svc.baseline().records[0].revision, 1);
        assert_eq!(svc.baseline().unread_count, 1);
        assert_eq!(svc.baseline().pending_count, 1);

        // Substantive change increments revision and emits deliverable upsert.
        let changed = intent(
            "perm-1",
            NotificationTemplate::SessionPermissionNeeded,
            NotificationSeverity::Error,
            NotificationDisposition::Task,
            Some("escalated"),
        );
        svc.raise(changed).unwrap();
        assert_eq!(svc.baseline().records[0].revision, 2);

        // Marking read clears unread_count but keeps pending_count.
        let outcome = svc.mark_read(&id, true).unwrap();
        assert_eq!(outcome.changed, 1);
        assert_eq!(svc.mark_read(&id, true).unwrap().changed, 0);
        let snap = svc.baseline();
        assert_eq!(snap.unread_count, 0);
        assert_eq!(snap.pending_count, 1);

        // Resolving clears pending_count and emits Resolved.
        svc.resolve(first.key.clone(), NotificationResolution::SourceResolved);
        let snap = svc.baseline();
        assert_eq!(snap.pending_count, 0);
        assert_eq!(snap.unread_count, 0);
        assert!(snap.records[0].is_resolved());

        // Re-raising a resolved key reopens the same record with unread cleared.
        let reopened = svc.raise(first).unwrap();
        assert_eq!(reopened, id);
        let snap = svc.baseline();
        assert!(!snap.records[0].is_resolved());
        assert!(!snap.records[0].is_read());
        assert_eq!(snap.unread_count, 1);
        assert_eq!(snap.pending_count, 1);

        let mut events = Vec::new();
        while let Ok(SubscriptionPoll::Event(ev)) = sub.subscription.try_poll() {
            events.push(ev.value);
        }
        assert!(matches!(
            &events[0],
            NotificationDelta::Upsert {
                deliverable: true,
                ..
            }
        ));
        assert!(matches!(
            &events[1],
            NotificationDelta::Upsert {
                deliverable: true,
                ..
            }
        ));
        assert!(matches!(&events[2], NotificationDelta::ReadChanged { .. }));
        assert!(matches!(
            &events[3],
            NotificationDelta::Resolved {
                resolution: NotificationResolution::SourceResolved,
                ..
            }
        ));
        assert!(matches!(
            &events[4],
            NotificationDelta::Upsert {
                deliverable: true,
                ..
            }
        ));
        assert_eq!(events.len(), 5);
    }

    #[test]
    fn startup_reconcile_hides_and_clears_prior_epoch_ghost_tasks() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("notifications");

        let first_epoch = NotificationService::open(service("b1", 10), Some(dir.clone()));
        first_epoch
            .raise(intent(
                "ghost-task",
                NotificationTemplate::SessionPermissionNeeded,
                NotificationSeverity::Warning,
                NotificationDisposition::Task,
                None,
            ))
            .unwrap();
        first_epoch
            .raise(intent(
                "past-event",
                NotificationTemplate::SessionTurnCompleted,
                NotificationSeverity::Success,
                NotificationDisposition::Event,
                Some("done"),
            ))
            .unwrap();
        first_epoch.shutdown();

        let second_epoch = NotificationService::open(service("b1", 11), Some(dir));
        // Before reconcile, the prior-epoch unresolved Task is hidden while Event stays visible.
        let before = second_epoch.baseline();
        assert_eq!(before.records.len(), 1);
        assert_eq!(before.records[0].key.dedupe_key, "past-event");
        assert_eq!(before.pending_count, 0);

        let reconciled = second_epoch.reconcile("sessions", &HashSet::new());
        assert_eq!(reconciled, 1);
        let after = second_epoch.baseline();
        assert_eq!(after.records.len(), 2);
        let ghost = after
            .records
            .iter()
            .find(|r| r.key.dedupe_key == "ghost-task")
            .unwrap();
        assert_eq!(ghost.resolution, Some(NotificationResolution::ReconciledStale));
        assert_eq!(after.pending_count, 0);
        second_epoch.shutdown();
    }

    #[test]
    fn corrupt_journal_degrades_gracefully_without_blocking_service() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("notifications");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notifications-v1.json"), b"{corrupt").unwrap();

        let svc = NotificationService::open(service("b1", 1), Some(dir));
        assert!(svc.last_journal_error().is_some());
        let id = svc
            .raise(intent(
                "ev-1",
                NotificationTemplate::SessionTurnFailed,
                NotificationSeverity::Error,
                NotificationDisposition::Event,
                None,
            ))
            .unwrap();
        assert_eq!(svc.baseline().records[0].id, id);
        svc.shutdown();
    }
}
