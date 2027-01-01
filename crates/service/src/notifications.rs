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
        NotificationIntent, NotificationSink, PushDeliveryJob, PushDispatcher,
    },
};
use morino_domain::notification::{
    MAX_PUSH_REGISTRATIONS, NotificationDisposition, NotificationId, NotificationKey,
    NotificationProducer, NotificationRecord, NotificationResolution, PushClientActivity,
    PushPlatform, PushRegistration,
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
    push_registrations: Vec<PushRegistration>,
    origin_presence: HashMap<u64, (String, PushClientActivity)>,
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
            origin_presence: HashMap::new(),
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

fn presence_rank(activity: PushClientActivity) -> u8 {
    match activity {
        PushClientActivity::Parked => 0,
        PushClientActivity::BackgroundGrace => 1,
        PushClientActivity::VisibleUnfocused => 2,
        PushClientActivity::ForegroundActive => 3,
    }
}

fn effective_presence(
    device_id: &str,
    origin_presence: &HashMap<u64, (String, PushClientActivity)>,
) -> PushClientActivity {
    origin_presence
        .values()
        .filter(|(dev, _)| dev == device_id)
        .map(|(_, activity)| *activity)
        .max_by_key(|activity| presence_rank(*activity))
        .unwrap_or(PushClientActivity::Parked)
}

fn should_push(record: &NotificationRecord, presence: PushClientActivity) -> bool {
    match presence {
        PushClientActivity::ForegroundActive | PushClientActivity::VisibleUnfocused => false,
        PushClientActivity::BackgroundGrace => record.disposition == NotificationDisposition::Task,
        PushClientActivity::Parked => true,
    }
}

/// Process-wide backend notification service.
pub struct NotificationService {
    service: ServiceId,
    state: Arc<Mutex<EngineState>>,
    hub: EventHub<NotificationBaseline, NotificationDelta>,
    persist: Option<PersistWorker>,
    allow_loopback_push_http: AtomicBool,
    push_dispatcher: Mutex<Option<Arc<dyn PushDispatcher>>>,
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
            allow_loopback_push_http: AtomicBool::new(false),
            push_dispatcher: Mutex::new(None),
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

    /// Removes all visible non-pending notifications (`Event` and already-resolved
    /// `Task` items) while keeping active unresolved `Task` records intact.
    pub fn clear_recent(&self) -> NotificationCommandOutcome {
        let (pruned, next_baseline, changed) = {
            let mut state = self.state.lock_or_recover();
            let mut kept = Vec::with_capacity(state.records.len());
            let mut pruned = Vec::new();
            let current_epoch = self.service.epoch;
            for record in std::mem::take(&mut state.records) {
                let visible = state.is_visible(&record, current_epoch);
                if !visible || record.is_pending_task() {
                    kept.push(record);
                } else {
                    pruned.push(record.id);
                }
            }
            state.records = kept;
            let changed = pruned.len();
            if changed > 0 {
                state.rebuild_index();
            }
            let baseline = state.visible_baseline(&self.service);
            (pruned, baseline, changed)
        };
        if changed > 0 {
            self.mark_dirty();
            self.publish_deltas(next_baseline, vec![NotificationDelta::Pruned { ids: pruned }]);
        }
        NotificationCommandOutcome { changed }
    }

    pub fn set_allow_loopback_push_http(&self, allow: bool) {
        self.allow_loopback_push_http.store(allow, Ordering::Release);
    }

    pub fn set_push_dispatcher(&self, dispatcher: Option<Arc<dyn PushDispatcher>>) {
        *self.push_dispatcher.lock_or_recover() = dispatcher;
    }

    pub fn register_push(
        &self,
        device_id: String,
        platform: PushPlatform,
        gateway_url: String,
        send_token: String,
    ) -> Result<NotificationCommandOutcome, NotificationError> {
        let registration = PushRegistration {
            device_id,
            platform,
            gateway_url,
            send_token,
            updated_at_ms: now_ms(),
        };
        let allow_loopback = self.allow_loopback_push_http.load(Ordering::Acquire);
        registration
            .validate(allow_loopback)
            .map_err(NotificationError::InvalidIntent)?;
        {
            let mut state = self.state.lock_or_recover();
            if let Some(existing) = state
                .push_registrations
                .iter_mut()
                .find(|entry| entry.device_id == registration.device_id)
            {
                *existing = registration;
            } else {
                state.push_registrations.push(registration);
                while state.push_registrations.len() > MAX_PUSH_REGISTRATIONS {
                    if let Some((oldest_idx, _)) = state
                        .push_registrations
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, entry)| entry.updated_at_ms)
                    {
                        state.push_registrations.remove(oldest_idx);
                    } else {
                        break;
                    }
                }
            }
        }
        self.mark_dirty();
        Ok(NotificationCommandOutcome { changed: 1 })
    }

    pub fn unregister_push(&self, device_id: &str) -> NotificationCommandOutcome {
        let removed = {
            let mut state = self.state.lock_or_recover();
            let before = state.push_registrations.len();
            state
                .push_registrations
                .retain(|entry| entry.device_id != device_id);
            state.origin_presence.retain(|_, (dev, _)| dev != device_id);
            before != state.push_registrations.len()
        };
        if removed {
            self.mark_dirty();
            NotificationCommandOutcome { changed: 1 }
        } else {
            NotificationCommandOutcome { changed: 0 }
        }
    }

    /// Removes a push registration only when both `device_id` and `send_token` still match.
    pub fn prune_push_registration(&self, device_id: &str, send_token: &str) -> bool {
        let removed = {
            let mut state = self.state.lock_or_recover();
            let before = state.push_registrations.len();
            state
                .push_registrations
                .retain(|entry| !(entry.device_id == device_id && entry.send_token == send_token));
            before != state.push_registrations.len()
        };
        if removed {
            self.mark_dirty();
        }
        removed
    }

    pub fn push_registrations(&self) -> Vec<PushRegistration> {
        self.state.lock_or_recover().push_registrations.clone()
    }

    pub fn set_origin_connected_if_absent(&self, origin: u64, device_id: String) {
        self.state
            .lock_or_recover()
            .origin_presence
            .entry(origin)
            .or_insert((device_id, PushClientActivity::ForegroundActive));
    }

    pub fn set_origin_presence(
        &self,
        origin: u64,
        device_id: String,
        activity: PushClientActivity,
    ) {
        self.state
            .lock_or_recover()
            .origin_presence
            .insert(origin, (device_id, activity));
    }

    pub fn clear_origin_presence(&self, origin: u64) {
        self.state.lock_or_recover().origin_presence.remove(&origin);
    }

    /// Re-validates right before an HTTP send attempt that the registration and
    /// unread/unresolved notification revision are still current.
    pub fn is_push_still_pending(
        &self,
        device_id: &str,
        send_token: &str,
        id: &NotificationId,
        revision: u64,
    ) -> bool {
        let state = self.state.lock_or_recover();
        let registration_live = state
            .push_registrations
            .iter()
            .any(|entry| entry.device_id == device_id && entry.send_token == send_token);
        if !registration_live {
            return false;
        }
        state.records.iter().any(|record| {
            &record.id == id
                && !record.is_resolved()
                && !record.is_read()
                && record.revision == revision
        })
    }

    pub fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        let dispatcher = self.push_dispatcher.lock_or_recover().take();
        if let Some(dispatcher) = dispatcher {
            dispatcher.shutdown();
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

        let (id, deltas, next_baseline, push_jobs, dirty) = {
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
            let push_jobs = if changed {
                let mut jobs = Vec::new();
                for delta in &deltas {
                    if let NotificationDelta::Upsert {
                        record,
                        deliverable: true,
                    } = delta
                        && !record.is_resolved()
                    {
                        for reg in &state.push_registrations {
                            let presence =
                                effective_presence(&reg.device_id, &state.origin_presence);
                            if should_push(record, presence) {
                                jobs.push(PushDeliveryJob {
                                    registration: reg.clone(),
                                    backend_id: self.service.backend.clone(),
                                    notification_id: record.id.clone(),
                                    revision: record.revision,
                                    template: record.template,
                                    disposition: record.disposition,
                                    severity: record.severity,
                                    created_at_ms: record.created_at_ms,
                                });
                            }
                        }
                    }
                }
                jobs
            } else {
                Vec::new()
            };
            let baseline = changed.then(|| state.visible_baseline(&self.service));
            (id, deltas, baseline, push_jobs, changed)
        };

        if dirty {
            self.mark_dirty();
            if let Some(baseline) = next_baseline {
                self.publish_deltas(baseline, deltas);
            }
            if !push_jobs.is_empty()
                && let Some(dispatcher) = self.push_dispatcher.lock_or_recover().clone()
            {
                for job in push_jobs {
                    dispatcher.enqueue(job);
                }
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

    #[test]
    fn push_registration_validates_evicts_persists_and_prunes_by_token_cas() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("notifications");
        let svc = NotificationService::open(service("b1", 1), Some(dir.clone()));

        // Loopback HTTP rejected unless explicitly allowed.
        assert!(
            svc.register_push(
                "dev-0".into(),
                morino_domain::notification::PushPlatform::Apns,
                "http://127.0.0.1:8080".into(),
                "tok-0".into(),
            )
            .is_err()
        );

        // Register MAX + 2 distinct devices and verify bounded eviction.
        for i in 0..(morino_domain::notification::MAX_PUSH_REGISTRATIONS + 2) {
            svc.register_push(
                format!("dev-{i}"),
                morino_domain::notification::PushPlatform::Fcm,
                "https://relay.example.com".into(),
                format!("tok-{i}"),
            )
            .unwrap();
        }
        assert_eq!(
            svc.push_registrations().len(),
            morino_domain::notification::MAX_PUSH_REGISTRATIONS
        );

        // Updating an existing device replaces token in place.
        let keep = svc.push_registrations()[0].device_id.clone();
        svc.register_push(
            keep.clone(),
            morino_domain::notification::PushPlatform::Apns,
            "https://relay.example.com".into(),
            "tok-rotated".into(),
        )
        .unwrap();
        // CAS prune with stale token must NOT remove the rotated entry.
        assert!(!svc.prune_push_registration(&keep, "tok-stale"));
        assert!(
            svc.push_registrations()
                .iter()
                .any(|r| r.device_id == keep && r.send_token == "tok-rotated")
        );
        // CAS prune with current token removes it.
        assert!(svc.prune_push_registration(&keep, "tok-rotated"));
        assert!(!svc.push_registrations().iter().any(|r| r.device_id == keep));

        // Remaining registrations persist across restart.
        let remaining = svc.push_registrations().len();
        svc.shutdown();
        let reopened = NotificationService::open(service("b1", 2), Some(dir));
        assert_eq!(reopened.push_registrations().len(), remaining);
        reopened.shutdown();
    }

    #[test]
    fn push_arbitration_respects_presence_modes_and_multi_origin_precedence() {
        use std::sync::{Arc, Mutex};

        use morino_api::notifications::{PushDeliveryJob, PushDispatcher};
        use morino_domain::notification::{PushClientActivity, PushPlatform};

        #[derive(Default)]
        struct RecordingDispatcher(Mutex<Vec<PushDeliveryJob>>);
        impl PushDispatcher for RecordingDispatcher {
            fn enqueue(&self, job: PushDeliveryJob) {
                self.0.lock().unwrap().push(job);
            }
            fn shutdown(&self) {}
        }

        let dispatcher = Arc::new(RecordingDispatcher::default());
        let svc = NotificationService::open(service("b1", 1), None);
        svc.set_push_dispatcher(Some(dispatcher.clone()));
        svc.register_push(
            "dev-a".into(),
            PushPlatform::Apns,
            "https://relay.example.com".into(),
            "tok-a".into(),
        )
        .unwrap();

        let task = |key: &str| {
            intent(
                key,
                NotificationTemplate::SessionPermissionNeeded,
                NotificationSeverity::Warning,
                NotificationDisposition::Task,
                None,
            )
        };
        let event = |key: &str| {
            intent(
                key,
                NotificationTemplate::SessionTurnCompleted,
                NotificationSeverity::Success,
                NotificationDisposition::Event,
                None,
            )
        };

        // No active origin => Parked => both Task and Event push.
        svc.raise(task("t1")).unwrap();
        svc.raise(event("e1")).unwrap();
        assert_eq!(dispatcher.0.lock().unwrap().len(), 2);

        // ForegroundActive origin suppresses both Task and Event.
        svc.set_origin_presence(1, "dev-a".into(), PushClientActivity::ForegroundActive);
        svc.raise(task("t2")).unwrap();
        svc.raise(event("e2")).unwrap();
        assert_eq!(dispatcher.0.lock().unwrap().len(), 2);

        // BackgroundGrace pushes Task only, not Event.
        svc.set_origin_presence(1, "dev-a".into(), PushClientActivity::BackgroundGrace);
        svc.raise(task("t3")).unwrap();
        svc.raise(event("e3")).unwrap();
        assert_eq!(dispatcher.0.lock().unwrap().len(), 3);

        // Multi-origin precedence: second ForegroundActive origin overrides BackgroundGrace.
        svc.set_origin_presence(2, "dev-a".into(), PushClientActivity::ForegroundActive);
        svc.raise(task("t4")).unwrap();
        assert_eq!(dispatcher.0.lock().unwrap().len(), 3);

        // Clearing foreground origin falls back to origin 1's BackgroundGrace.
        svc.clear_origin_presence(2);
        svc.raise(task("t5")).unwrap();
        assert_eq!(dispatcher.0.lock().unwrap().len(), 4);

        // VisibleUnfocused suppresses both.
        svc.set_origin_presence(1, "dev-a".into(), PushClientActivity::VisibleUnfocused);
        svc.raise(task("t6")).unwrap();
        assert_eq!(dispatcher.0.lock().unwrap().len(), 4);

        svc.shutdown();
    }

    #[test]
    fn push_pre_send_check_cancels_when_resolved_read_superseded_or_rotated() {
        use morino_domain::notification::PushPlatform;

        let svc = NotificationService::open(service("b1", 1), None);
        svc.register_push(
            "dev-1".into(),
            PushPlatform::Apns,
            "https://relay.example.com".into(),
            "tok-1".into(),
        )
        .unwrap();

        let i1 = intent(
            "p1",
            NotificationTemplate::SessionPermissionNeeded,
            NotificationSeverity::Warning,
            NotificationDisposition::Task,
            None,
        );
        let id = svc.raise(i1.clone()).unwrap();
        assert!(svc.is_push_still_pending("dev-1", "tok-1", &id, 1));
        assert!(!svc.is_push_still_pending("dev-1", "tok-1", &id, 2));
        assert!(!svc.is_push_still_pending("dev-1", "tok-wrong", &id, 1));

        // Marking read cancels pending push.
        svc.mark_read(&id, true).unwrap();
        assert!(!svc.is_push_still_pending("dev-1", "tok-1", &id, 2));

        // Substantive update + resolve cancels pending push.
        let i2 = intent(
            "p1",
            NotificationTemplate::SessionPermissionNeeded,
            NotificationSeverity::Error,
            NotificationDisposition::Task,
            Some("urgent"),
        );
        svc.raise(i2).unwrap();
        svc.resolve(i1.key, NotificationResolution::SourceResolved);
        assert!(!svc.is_push_still_pending("dev-1", "tok-1", &id, 3));

        // Token rotation cancels old token check.
        let i3 = intent(
            "p2",
            NotificationTemplate::SessionTurnFailed,
            NotificationSeverity::Error,
            NotificationDisposition::Event,
            None,
        );
        let id2 = svc.raise(i3).unwrap();
        assert!(svc.is_push_still_pending("dev-1", "tok-1", &id2, 1));
        svc.register_push(
            "dev-1".into(),
            PushPlatform::Apns,
            "https://relay.example.com".into(),
            "tok-2".into(),
        )
        .unwrap();
        assert!(!svc.is_push_still_pending("dev-1", "tok-1", &id2, 1));
        assert!(svc.is_push_still_pending("dev-1", "tok-2", &id2, 1));
        svc.shutdown();
    }

    #[test]
    fn clear_recent_prunes_events_and_resolved_tasks_keeps_pending_and_persists() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let svc = NotificationService::open(service("b1", 1), Some(dir.clone()));
        let sub = svc.subscribe(None).unwrap();

        let pending_id = svc
            .raise(intent(
                "pending-task",
                NotificationTemplate::SessionPermissionNeeded,
                NotificationSeverity::Warning,
                NotificationDisposition::Task,
                None,
            ))
            .unwrap();
        let resolved_intent = intent(
            "resolved-task",
            NotificationTemplate::SessionInputNeeded,
            NotificationSeverity::Info,
            NotificationDisposition::Task,
            None,
        );
        let resolved_id = svc.raise(resolved_intent.clone()).unwrap();
        svc.resolve(resolved_intent.key, NotificationResolution::SourceResolved);
        let unread_event_id = svc
            .raise(intent(
                "unread-event",
                NotificationTemplate::SessionTurnCompleted,
                NotificationSeverity::Success,
                NotificationDisposition::Event,
                None,
            ))
            .unwrap();
        let read_event_id = svc
            .raise(intent(
                "read-event",
                NotificationTemplate::SessionTurnFailed,
                NotificationSeverity::Error,
                NotificationDisposition::Event,
                None,
            ))
            .unwrap();
        svc.mark_read(&read_event_id, true).unwrap();

        let outcome = svc.clear_recent();
        assert_eq!(outcome.changed, 3);
        let baseline = svc.baseline();
        assert_eq!(baseline.records.len(), 1);
        assert_eq!(baseline.records[0].id, pending_id);
        assert_eq!(baseline.pending_count, 1);
        assert_eq!(baseline.unread_count, 1);

        let mut saw_pruned = false;
        while let Ok(SubscriptionPoll::Event(ev)) = sub.subscription.try_poll() {
            if let NotificationDelta::Pruned { ids } = ev.value {
                assert!(ids.contains(&resolved_id));
                assert!(ids.contains(&unread_event_id));
                assert!(ids.contains(&read_event_id));
                assert!(!ids.contains(&pending_id));
                saw_pruned = true;
            }
        }
        assert!(saw_pruned, "expected NotificationDelta::Pruned on open subscription");

        // Clearing again is a no-op.
        assert_eq!(svc.clear_recent().changed, 0);

        // Cleared state persists across journal flush and reopen.
        svc.shutdown();
        let reopened = NotificationService::open(service("b1", 2), Some(dir));
        let mut active_keys = HashSet::new();
        active_keys.insert("pending-task".to_owned());
        reopened.reconcile("sessions", &active_keys);
        let after = reopened.baseline();
        assert_eq!(after.records.len(), 1);
        assert_eq!(after.records[0].id, pending_id);
        reopened.shutdown();
    }
}
