//! Business-free plugin contract and registry for feature runtimes.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::settings::locale::SupportedLocale;
use tokio::sync::Notify;

use crate::{
    scope::{DetachReason, PrewarmTarget, ScopeAttachment, WorkspaceCatalog},
    tasks::TaskRunner,
};

#[derive(Clone)]
pub struct RuntimeEnv {
    pub request: Arc<AtomicU64>,
    pub stop: Arc<AtomicBool>,
    pub worker_notify: Arc<Notify>,
    pub ui_wake: Arc<Notify>,
    pub client_directory: PathBuf,
}

impl RuntimeEnv {
    pub fn current_request(&self) -> Option<u64> {
        (!self.stop.load(Ordering::Acquire)).then(|| self.request.load(Ordering::Acquire))
    }

    pub fn wake_worker(&self) {
        self.worker_notify.notify_one();
    }
}

pub struct PollContext<'a> {
    pub now: Instant,
    pub stopping: bool,
    pub active_request: u64,
    pub current_request: &'a AtomicU64,
    pub scope_healthy: bool,
    pub tasks: &'a mut TaskRunner,
    pub ui_wake: &'a Arc<Notify>,
}

/// Request-sequence and shutdown gate owned by a feature runtime without exposing
/// business types to the runtime kernel.
pub trait RequestGate: Send + Sync {
    fn advance(
        &self,
        request: &AtomicU64,
        stop: &AtomicBool,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String>;

    fn on_stop(&self, stop: &AtomicBool);
}

/// Two-phase commit handle for workspace archival checks (for example, unsaved
/// editor buffers).
pub trait ArchiveCommit: Send {
    fn commit(self: Box<Self>);
}

pub trait FeatureRuntime: Send {
    fn id(&self) -> &'static str;

    fn on_primary_connected(&mut self) {}

    fn on_select_started(
        &mut self,
        _request: u64,
        _workspace: &WorkspaceKey,
        _control: &dyn Any,
        _ctx: &mut PollContext<'_>,
    ) {
    }

    fn on_scope_attached(
        &mut self,
        _scope: &ScopeAttachment<'_>,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn on_scope_revealed(&mut self, _scope: &ScopeAttachment<'_>, _ctx: &mut PollContext<'_>) {}

    fn on_scope_detached(
        &mut self,
        _reason: DetachReason,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn on_prewarm_start(&mut self, _target: &PrewarmTarget<'_>, _ctx: &mut PollContext<'_>) {}

    fn on_prewarm_poll(
        &mut self,
        _workspace: &WorkspaceKey,
        _service: &ServiceId,
        _ctx: &mut PollContext<'_>,
    ) -> bool {
        true
    }

    fn on_prewarm_cancel(&mut self, _workspace: &WorkspaceKey, _service: &ServiceId) {}

    fn on_catalog_updated(&mut self, _catalog: &WorkspaceCatalog, _ctx: &mut PollContext<'_>) {}

    fn prepare_workspace_archive(
        &mut self,
        _key: &WorkspaceKey,
    ) -> Result<Option<Box<dyn ArchiveCommit>>, String> {
        Ok(None)
    }

    fn on_workspace_archived(&mut self, _key: &WorkspaceKey, _ctx: &mut PollContext<'_>) {}

    fn on_locale_changed(&mut self, _locale: SupportedLocale) {}

    fn poll(&mut self, _ctx: &mut PollContext<'_>) -> bool {
        false
    }

    fn next_deadline(&self) -> Option<Instant> {
        None
    }

    fn on_shutdown(&mut self, _ctx: &mut PollContext<'_>) {}

    fn on_finished(&mut self) {}

    fn is_settled(&self) -> bool {
        true
    }
}

#[derive(Default)]
pub struct FeatureHandles {
    handles: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
    gates: Vec<Box<dyn RequestGate>>,
}

impl FeatureHandles {
    pub fn insert<H: Any + Send + Sync + 'static>(&mut self, handle: H) {
        let type_id = TypeId::of::<H>();
        assert!(
            !self.handles.contains_key(&type_id),
            "duplicate feature handle registered: {}",
            std::any::type_name::<H>()
        );
        self.handles.insert(type_id, Box::new(handle));
    }

    pub fn get<H: Any + Send + Sync + 'static>(&self) -> Option<&H> {
        self.handles
            .get(&TypeId::of::<H>())
            .and_then(|handle| handle.downcast_ref::<H>())
    }

    pub fn register_gate(&mut self, gate: Box<dyn RequestGate>) {
        self.gates.push(gate);
    }

    /// Run every registered gate before committing `next` into `request`.
    pub fn advance_request(
        &self,
        request: &AtomicU64,
        stop: &AtomicBool,
        next: u64,
    ) -> Result<(), String> {
        fn advance_chain(
            gates: &[Box<dyn RequestGate>],
            request: &AtomicU64,
            stop: &AtomicBool,
            next: u64,
        ) -> Result<(), String> {
            match gates.split_first() {
                None => {
                    if stop.load(Ordering::Acquire) {
                        return Err("The connection worker has stopped".into());
                    }
                    request.store(next, Ordering::Release);
                    Ok(())
                }
                Some((head, tail)) => head.advance(request, stop, next, &mut || {
                    advance_chain(tail, request, stop, next)
                }),
            }
        }
        advance_chain(&self.gates, request, stop, next)
    }

    /// Close all registered gates and always publish `stop = true`.
    pub fn stop_gates(&self, stop: &AtomicBool) {
        for gate in &self.gates {
            gate.on_stop(stop);
        }
        stop.store(true, Ordering::Release);
    }
}

pub type FeatureInstaller = Box<
    dyn FnOnce(&RuntimeEnv, &mut FeatureHandles, &mut FeatureRegistry) -> std::io::Result<()>
        + Send,
>;

#[derive(Default)]
pub struct FeatureRegistry {
    features: Vec<Box<dyn FeatureRuntime>>,
}

impl FeatureRegistry {
    pub fn register(&mut self, feature: Box<dyn FeatureRuntime>) {
        let id = feature.id();
        assert!(
            !self.features.iter().any(|existing| existing.id() == id),
            "duplicate feature runtime registered: {id}"
        );
        self.features.push(feature);
    }

    pub fn is_empty(&self) -> bool {
        self.features.is_empty()
    }

    pub fn len(&self) -> usize {
        self.features.len()
    }

    pub fn notify_primary_connected(&mut self) {
        for feature in &mut self.features {
            feature.on_primary_connected();
        }
    }

    pub fn notify_select_started(
        &mut self,
        request: u64,
        workspace: &WorkspaceKey,
        control: &dyn Any,
        ctx: &mut PollContext<'_>,
    ) {
        for feature in &mut self.features {
            feature.on_select_started(request, workspace, control, ctx);
        }
    }

    pub fn notify_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        for feature in &mut self.features {
            feature.on_scope_attached(scope, ctx)?;
        }
        Ok(())
    }

    pub fn notify_scope_revealed(
        &mut self,
        scope: &ScopeAttachment<'_>,
        ctx: &mut PollContext<'_>,
    ) {
        for feature in &mut self.features {
            feature.on_scope_revealed(scope, ctx);
        }
    }

    pub fn notify_scope_detached(
        &mut self,
        reason: DetachReason,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        for feature in &mut self.features {
            feature.on_scope_detached(reason, ctx)?;
        }
        Ok(())
    }

    pub fn notify_prewarm_start(&mut self, target: &PrewarmTarget<'_>, ctx: &mut PollContext<'_>) {
        for feature in &mut self.features {
            feature.on_prewarm_start(target, ctx);
        }
    }

    pub fn poll_prewarm(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        ctx: &mut PollContext<'_>,
    ) -> bool {
        let mut settled = true;
        for feature in &mut self.features {
            settled &= feature.on_prewarm_poll(workspace, service, ctx);
        }
        settled
    }

    pub fn notify_prewarm_cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        for feature in &mut self.features {
            feature.on_prewarm_cancel(workspace, service);
        }
    }

    pub fn notify_catalog_updated(
        &mut self,
        catalog: &WorkspaceCatalog,
        ctx: &mut PollContext<'_>,
    ) {
        for feature in &mut self.features {
            feature.on_catalog_updated(catalog, ctx);
        }
    }

    pub fn prepare_workspace_archive(
        &mut self,
        key: &WorkspaceKey,
    ) -> Result<Vec<Box<dyn ArchiveCommit>>, String> {
        let mut commits = Vec::new();
        for feature in &mut self.features {
            if let Some(commit) = feature.prepare_workspace_archive(key)? {
                commits.push(commit);
            }
        }
        Ok(commits)
    }

    pub fn notify_workspace_archived(&mut self, key: &WorkspaceKey, ctx: &mut PollContext<'_>) {
        for feature in &mut self.features {
            feature.on_workspace_archived(key, ctx);
        }
    }

    pub fn notify_locale_changed(&mut self, locale: SupportedLocale) {
        for feature in &mut self.features {
            feature.on_locale_changed(locale);
        }
    }

    pub fn poll_all(&mut self, ctx: &mut PollContext<'_>) -> bool {
        let mut changed = false;
        for feature in &mut self.features {
            changed |= feature.poll(ctx);
        }
        changed
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.features
            .iter()
            .filter_map(|feature| feature.next_deadline())
            .min()
    }

    pub fn notify_shutdown(&mut self, ctx: &mut PollContext<'_>) {
        for feature in &mut self.features {
            feature.on_shutdown(ctx);
        }
    }

    pub fn notify_finished(&mut self) {
        for feature in &mut self.features {
            feature.on_finished();
        }
    }

    pub fn all_settled(&self) -> bool {
        self.features.iter().all(|feature| feature.is_settled())
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Mutex, time::Duration};

    use super::*;

    struct TestFeature {
        id: &'static str,
        changed: bool,
        deadline: Option<Instant>,
        settled: bool,
        events: Arc<Mutex<Vec<String>>>,
    }

    impl FeatureRuntime for TestFeature {
        fn id(&self) -> &'static str {
            self.id
        }

        fn on_scope_detached(
            &mut self,
            reason: DetachReason,
            _ctx: &mut PollContext<'_>,
        ) -> Result<(), String> {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:detach:{reason:?}", self.id));
            Ok(())
        }

        fn on_locale_changed(&mut self, locale: SupportedLocale) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:locale:{locale:?}", self.id));
        }

        fn poll(&mut self, _ctx: &mut PollContext<'_>) -> bool {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:poll", self.id));
            self.changed
        }

        fn next_deadline(&self) -> Option<Instant> {
            self.deadline
        }

        fn on_shutdown(&mut self, _ctx: &mut PollContext<'_>) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:shutdown", self.id));
            self.settled = true;
        }

        fn on_finished(&mut self) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:finished", self.id));
        }

        fn is_settled(&self) -> bool {
            self.settled
        }
    }

    #[test]
    fn registry_preserves_order_aggregates_polls_and_picks_earliest_deadline() {
        let now = Instant::now();
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut registry = FeatureRegistry::default();
        registry.register(Box::new(TestFeature {
            id: "alpha",
            changed: true,
            deadline: Some(now + Duration::from_secs(5)),
            settled: false,
            events: events.clone(),
        }));
        registry.register(Box::new(TestFeature {
            id: "beta",
            changed: false,
            deadline: Some(now + Duration::from_secs(1)),
            settled: true,
            events: events.clone(),
        }));

        assert_eq!(registry.len(), 2);
        assert!(!registry.all_settled());
        assert_eq!(registry.next_deadline(), Some(now + Duration::from_secs(1)));

        let request = AtomicU64::new(4);
        let mut tasks = TaskRunner::default();
        let ui_wake = Arc::new(Notify::new());
        let mut ctx = PollContext {
            now,
            stopping: false,
            active_request: 4,
            current_request: &request,
            scope_healthy: true,
            tasks: &mut tasks,
            ui_wake: &ui_wake,
        };

        assert!(registry.poll_all(&mut ctx));
        registry
            .notify_scope_detached(DetachReason::Navigate, &mut ctx)
            .unwrap();
        registry.notify_locale_changed(SupportedLocale::ZhCn);
        registry.notify_shutdown(&mut ctx);
        registry.notify_finished();
        assert!(registry.all_settled());

        assert_eq!(
            *events.lock().unwrap(),
            vec![
                "alpha:poll",
                "beta:poll",
                "alpha:detach:Navigate",
                "beta:detach:Navigate",
                "alpha:locale:ZhCn",
                "beta:locale:ZhCn",
                "alpha:shutdown",
                "beta:shutdown",
                "alpha:finished",
                "beta:finished",
            ]
        );
    }

    #[test]
    #[should_panic(expected = "duplicate feature runtime registered: alpha")]
    fn registry_rejects_duplicate_feature_ids() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let mut registry = FeatureRegistry::default();
        registry.register(Box::new(TestFeature {
            id: "alpha",
            changed: false,
            deadline: None,
            settled: true,
            events: events.clone(),
        }));
        registry.register(Box::new(TestFeature {
            id: "alpha",
            changed: false,
            deadline: None,
            settled: true,
            events,
        }));
    }

    #[test]
    fn feature_handles_store_and_retrieve_by_type() {
        #[derive(Debug, PartialEq, Eq)]
        struct AlphaHandle(u32);
        #[derive(Debug, PartialEq, Eq)]
        struct BetaHandle(&'static str);

        let mut handles = FeatureHandles::default();
        handles.insert(AlphaHandle(42));
        handles.insert(BetaHandle("ok"));

        assert_eq!(handles.get::<AlphaHandle>(), Some(&AlphaHandle(42)));
        assert_eq!(handles.get::<BetaHandle>(), Some(&BetaHandle("ok")));
        assert_eq!(handles.get::<u64>(), None);
    }

    #[test]
    fn poll_prewarm_visits_every_feature_without_short_circuiting() {
        use octarium_api::BackendId;
        use octarium_domain::workspace::WorkspaceId;

        struct PrewarmProbe {
            id: &'static str,
            settled: bool,
            events: Arc<Mutex<Vec<&'static str>>>,
        }

        impl FeatureRuntime for PrewarmProbe {
            fn id(&self) -> &'static str {
                self.id
            }

            fn on_prewarm_poll(
                &mut self,
                _workspace: &WorkspaceKey,
                _service: &ServiceId,
                _ctx: &mut PollContext<'_>,
            ) -> bool {
                self.events.lock().unwrap().push(self.id);
                self.settled
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let mut registry = FeatureRegistry::default();
        registry.register(Box::new(PrewarmProbe {
            id: "first",
            settled: false,
            events: events.clone(),
        }));
        registry.register(Box::new(PrewarmProbe {
            id: "second",
            settled: true,
            events: events.clone(),
        }));

        let backend = BackendId::parse("prewarm").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let service = ServiceId { backend, epoch: 1 };
        let request = AtomicU64::new(1);
        let mut tasks = TaskRunner::default();
        let ui_wake = Arc::new(Notify::new());
        let mut ctx = PollContext {
            now: Instant::now(),
            stopping: false,
            active_request: 1,
            current_request: &request,
            scope_healthy: true,
            tasks: &mut tasks,
            ui_wake: &ui_wake,
        };

        assert!(!registry.poll_prewarm(&workspace, &service, &mut ctx));
        assert_eq!(*events.lock().unwrap(), vec!["first", "second"]);
    }

    #[test]
    fn request_gates_chain_refuse_and_set_stop_even_when_empty() {
        struct RecordingGate {
            name: &'static str,
            refuse: bool,
            log: Arc<Mutex<Vec<String>>>,
        }

        impl RequestGate for RecordingGate {
            fn advance(
                &self,
                _request: &AtomicU64,
                _stop: &AtomicBool,
                next: u64,
                commit: &mut dyn FnMut() -> Result<(), String>,
            ) -> Result<(), String> {
                self.log
                    .lock()
                    .unwrap()
                    .push(format!("{}:advance:{next}", self.name));
                if self.refuse {
                    return Err(format!("{}:refused", self.name));
                }
                commit()
            }

            fn on_stop(&self, stop: &AtomicBool) {
                self.log.lock().unwrap().push(format!("{}:stop", self.name));
                stop.store(true, Ordering::Release);
            }
        }

        // Empty gate chain still advances and stops.
        let empty = FeatureHandles::default();
        let request = AtomicU64::new(1);
        let stop = AtomicBool::new(false);
        empty.advance_request(&request, &stop, 2).unwrap();
        assert_eq!(request.load(Ordering::Acquire), 2);
        empty.stop_gates(&stop);
        assert!(stop.load(Ordering::Acquire));
        assert!(empty.advance_request(&request, &stop, 3).is_err());

        // Chained gates run in registration order and refuse cleanly.
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut handles = FeatureHandles::default();
        handles.register_gate(Box::new(RecordingGate {
            name: "first",
            refuse: false,
            log: log.clone(),
        }));
        handles.register_gate(Box::new(RecordingGate {
            name: "second",
            refuse: true,
            log: log.clone(),
        }));
        let request = AtomicU64::new(1);
        let stop = AtomicBool::new(false);
        let err = handles.advance_request(&request, &stop, 5).unwrap_err();
        assert_eq!(err, "second:refused");
        assert_eq!(request.load(Ordering::Acquire), 1);

        handles.stop_gates(&stop);
        assert!(stop.load(Ordering::Acquire));
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "first:advance:5",
                "second:advance:5",
                "first:stop",
                "second:stop"
            ]
        );
    }

    #[test]
    fn select_started_and_archive_commit_dispatch_across_registry() {
        use octarium_api::BackendId;
        use octarium_domain::workspace::WorkspaceId;

        struct ProbeCommit(Arc<Mutex<Vec<&'static str>>>);
        impl ArchiveCommit for ProbeCommit {
            fn commit(self: Box<Self>) {
                self.0.lock().unwrap().push("committed");
            }
        }

        struct ProbeFeature {
            log: Arc<Mutex<Vec<&'static str>>>,
            fail_archive: bool,
        }
        impl FeatureRuntime for ProbeFeature {
            fn id(&self) -> &'static str {
                "probe"
            }

            fn on_primary_connected(&mut self) {}

            fn on_select_started(
                &mut self,
                request: u64,
                _workspace: &WorkspaceKey,
                control: &dyn Any,
                _ctx: &mut PollContext<'_>,
            ) {
                assert_eq!(request, 7);
                assert_eq!(control.downcast_ref::<&str>(), Some(&"ctrl"));
                self.log.lock().unwrap().push("select_started");
            }

            fn prepare_workspace_archive(
                &mut self,
                _key: &WorkspaceKey,
            ) -> Result<Option<Box<dyn ArchiveCommit>>, String> {
                if self.fail_archive {
                    return Err("dirty editor".into());
                }
                self.log.lock().unwrap().push("prepared");
                Ok(Some(Box::new(ProbeCommit(self.log.clone()))))
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let mut registry = FeatureRegistry::default();
        registry.register(Box::new(ProbeFeature {
            log: log.clone(),
            fail_archive: false,
        }));
        let key = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let request = AtomicU64::new(7);
        let mut tasks = TaskRunner::default();
        let ui_wake = Arc::new(Notify::new());
        let mut ctx = PollContext {
            now: Instant::now(),
            stopping: false,
            active_request: 7,
            current_request: &request,
            scope_healthy: true,
            tasks: &mut tasks,
            ui_wake: &ui_wake,
        };
        let control: &'static str = "ctrl";
        registry.notify_select_started(7, &key, &control, &mut ctx);
        let commits = registry.prepare_workspace_archive(&key).unwrap();
        assert_eq!(commits.len(), 1);
        for commit in commits {
            commit.commit();
        }
        assert_eq!(
            *log.lock().unwrap(),
            vec!["select_started", "prepared", "committed"]
        );
    }
}
