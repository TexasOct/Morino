//! Business-free workspace observation stream backed by the acquired workspace lane.

use std::time::Duration;

use crate::selection::validate_snapshot;
use octarium_api::{
    BackendError, BackendHandle, BackendSnapshot, ErrorCode, ServiceId, Subscription,
    SubscriptionPoll, WorkspaceKey,
    events::BackendEvent,
    identity::{EventCursor, ResourceKey},
    snapshots::RegistrySnapshot,
};
use octarium_ui_core::runtime::clock::AwakeDeadline;

const EVENT_QUOTA: usize = 64;
const RESYNC_BACKOFF_MS: [u64; 5] = [50, 100, 200, 400, 800];

pub struct WorkspaceObserver {
    workspace: WorkspaceKey,
    service: ServiceId,
    cursor: Option<EventCursor>,
    snapshot: Option<BackendSnapshot>,
    subscription: Option<Subscription<BackendEvent>>,
    resync: bool,
    resync_retry_at: Option<AwakeDeadline>,
    resync_attempts: u32,
    closed: bool,
    released: bool,
    observation_error: Option<BackendError>,
    registry_dirty: bool,
}

impl WorkspaceObserver {
    pub fn subscribe(
        backend: &BackendHandle,
        workspace: WorkspaceKey,
    ) -> Result<Self, BackendError> {
        let service = backend.identity();
        service.validate_workspace(&workspace)?;
        if service.epoch == 0 {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "zero service epoch",
            ));
        }
        let mut observer = Self {
            workspace,
            service,
            cursor: None,
            snapshot: None,
            subscription: None,
            resync: true,
            resync_retry_at: None,
            resync_attempts: 0,
            closed: false,
            released: false,
            observation_error: None,
            registry_dirty: false,
        };
        match observer.connect_stream(backend) {
            Ok(()) => {}
            Err(error) if error.code == ErrorCode::Busy => {}
            Err(error) => return Err(error),
        }
        Ok(observer)
    }

    fn schedule_resync_backoff(&mut self) {
        let index = (self.resync_attempts as usize).min(RESYNC_BACKOFF_MS.len() - 1);
        self.resync_attempts = self.resync_attempts.saturating_add(1);
        self.resync_retry_at = Some(AwakeDeadline::after(Duration::from_millis(
            RESYNC_BACKOFF_MS[index],
        )));
    }

    fn connect_stream(&mut self, backend: &BackendHandle) -> Result<(), BackendError> {
        if let Some(error) = &self.observation_error {
            return Err(error.clone());
        }
        match self.connect_stream_inner(backend) {
            Ok(()) => Ok(()),
            Err(error) if error.code == ErrorCode::Busy => {
                self.schedule_resync_backoff();
                Err(error)
            }
            Err(error) => {
                self.subscription = None;
                self.closed = true;
                self.observation_error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn connect_stream_inner(&mut self, backend: &BackendHandle) -> Result<(), BackendError> {
        self.service.validate_service(&backend.identity())?;
        let subscription = backend
            .snapshot_subscribe(vec![ResourceKey::Workspace(self.workspace.clone())], None)?;
        let snapshot = subscription.snapshot;
        validate_snapshot(&snapshot, &self.service, &self.workspace)
            .map_err(|detail| BackendError::new(ErrorCode::InvalidInput, detail))?;
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| snapshot.cursor.revision < cursor.revision)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "bootstrap cursor regressed",
            ));
        }
        if !snapshot
            .registry
            .workspaces
            .iter()
            .any(|entry| entry.id == self.workspace.workspace)
        {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "bound workspace is absent from registry",
            ));
        }
        self.cursor = Some(snapshot.cursor.clone());
        self.snapshot = Some(snapshot);
        self.subscription = Some(subscription.subscription);
        self.resync = false;
        self.resync_retry_at = None;
        self.resync_attempts = 0;
        self.closed = false;
        self.released = false;
        self.registry_dirty = true;
        Ok(())
    }

    pub fn snapshot(&self) -> Option<&BackendSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn is_healthy(&self) -> bool {
        !self.closed && !self.released && !self.resync && self.observation_error.is_none()
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn is_released(&self) -> bool {
        self.released
    }

    pub fn is_refreshing(&self) -> bool {
        self.resync && !self.closed
    }

    pub fn error(&self) -> Option<&BackendError> {
        self.observation_error.as_ref()
    }

    pub fn take_registry(&mut self) -> Option<&RegistrySnapshot> {
        if std::mem::take(&mut self.registry_dirty) {
            self.snapshot.as_ref().map(|snapshot| &snapshot.registry)
        } else {
            None
        }
    }

    pub fn withdraw(&mut self) {
        self.subscription = None;
        self.closed = true;
        self.resync = false;
        self.resync_retry_at = None;
        self.resync_attempts = 0;
    }

    pub fn poll(&mut self, backend: &BackendHandle) -> bool {
        if self.observation_error.is_some() || self.closed {
            return false;
        }
        if self.resync {
            if self
                .resync_retry_at
                .is_some_and(|deadline| !deadline.is_expired())
            {
                return false;
            }
            return match self.connect_stream(backend) {
                Ok(()) => true,
                Err(error) if error.code == ErrorCode::Busy => false,
                Err(_) => true,
            };
        }
        let mut changed = false;
        for _ in 0..EVENT_QUOTA {
            if self.closed || self.resync {
                break;
            }
            let Some(subscription) = self.subscription.as_ref() else {
                break;
            };
            match subscription.try_poll() {
                Ok(SubscriptionPoll::Empty) => break,
                Ok(SubscriptionPoll::Closed) => {
                    self.subscription = None;
                    self.closed = true;
                    changed = true;
                    break;
                }
                Ok(SubscriptionPoll::ResyncRequired { cursor }) => {
                    if let Err(error) = self.service.validate_service(&cursor.service) {
                        self.subscription = None;
                        self.closed = true;
                        self.observation_error = Some(error);
                        changed = true;
                        break;
                    }
                    self.resync = true;
                    self.resync_retry_at = None;
                    self.resync_attempts = 0;
                    self.subscription = None;
                    changed = true;
                    if let Err(error) = self.connect_stream(backend)
                        && error.code != ErrorCode::Busy
                    {
                        break;
                    }
                }
                Ok(SubscriptionPoll::Event(event)) => {
                    if let Err(error) = self.accept_event(event) {
                        self.subscription = None;
                        self.closed = true;
                        self.observation_error = Some(error);
                        changed = true;
                        break;
                    }
                    changed = true;
                }
                Err(error) if error.code == ErrorCode::Busy => break,
                Err(error) => {
                    self.subscription = None;
                    self.closed = true;
                    self.observation_error = Some(error);
                    changed = true;
                    break;
                }
            }
        }
        changed
    }

    fn accept_event(
        &mut self,
        event: octarium_api::events::Event<BackendEvent>,
    ) -> Result<(), BackendError> {
        self.service.validate_service(&event.cursor.service)?;
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| event.cursor.revision <= cursor.revision)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "event cursor duplicated or regressed",
            ));
        }
        self.cursor = Some(event.cursor.clone());
        match event.value {
            BackendEvent::RegistryChanged(registry) => {
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.cursor = event.cursor;
                    snapshot.registry = registry;
                }
                self.registry_dirty = true;
            }
            BackendEvent::WorkspaceReleased(workspace) if workspace == self.workspace => {
                self.released = true;
                self.closed = true;
                self.subscription = None;
            }
            BackendEvent::Diagnostic { resource, error } => {
                let matching = match resource {
                    ResourceKey::Backend(backend) => backend == self.service.backend,
                    ResourceKey::Workspace(workspace) => workspace == self.workspace,
                    ResourceKey::Session(session) => session.workspace == self.workspace,
                    ResourceKey::File(file) => file.workspace == self.workspace,
                };
                if matching {
                    self.observation_error = Some(error);
                }
            }
            _ => {
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.cursor = event.cursor;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        num::NonZeroUsize,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use octarium_api::{
        Backend, BackendError, BackendId, BackendSnapshot, Command, CommandResult, ErrorCode,
        Query, QueryResult, ServiceId, Wake, WorkspaceKey,
        capabilities::Capabilities,
        events::{BackendEvent, EventHub},
        identity::{EventCursor, RequestId, ResourceKey},
        requests::{Cancellation, RequestHandle},
        snapshots::{RegistrySnapshot, SnapshotSubscription},
    };
    use octarium_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId};

    use super::WorkspaceObserver;

    struct FakeBackend {
        service: ServiceId,
        busy: AtomicBool,
        subscribes: AtomicUsize,
        hub: EventHub<BackendSnapshot, BackendEvent>,
    }

    impl FakeBackend {
        fn new(service: ServiceId, workspace: &WorkspaceKey) -> Arc<Self> {
            let mut registry = RegistrySnapshot::default();
            registry.workspaces.push(WorkspaceDefinition {
                id: workspace.workspace.clone(),
                project_id: ProjectId::from_persisted_path(std::path::Path::new("/tmp/proj"))
                    .unwrap(),
                checkout: None,
                name: "main".into(),
                session_ids: Vec::new(),
            });
            let snapshot = BackendSnapshot {
                cursor: EventCursor {
                    service: service.clone(),
                    revision: 1,
                },
                registry,
                sessions: Vec::new(),
                terminal_agents: Vec::new(),
                queue_recoveries: Vec::new(),
            };
            Arc::new(Self {
                hub: EventHub::new(service.clone(), snapshot),
                service,
                busy: AtomicBool::new(true),
                subscribes: AtomicUsize::new(0),
            })
        }
    }

    impl Backend for FakeBackend {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                sessions: true,
                settings: false,
                extensions: false,
                files: false,
                file_save: false,
                workspace_registry: true,
                request_capacity: NonZeroUsize::new(8).unwrap(),
                subscription_capacity: NonZeroUsize::new(8).unwrap(),
                lifetime: octarium_api::capabilities::LocalLifetimePolicy::desktop(),
            }
        }

        fn command(&self, _command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            Err(BackendError::new(ErrorCode::Unsupported, "unused"))
        }

        fn query(&self, _query: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            Err(BackendError::new(ErrorCode::Unsupported, "unused"))
        }

        fn snapshot_subscribe(
            &self,
            _resources: Vec<ResourceKey>,
            wake: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            self.subscribes.fetch_add(1, Ordering::SeqCst);
            if self.busy.load(Ordering::SeqCst) {
                return Err(BackendError::new(ErrorCode::Busy, "contended"));
            }
            let bootstrap = self
                .hub
                .snapshot_subscribe(NonZeroUsize::new(8).unwrap(), wake)?;
            let mut snapshot = bootstrap.snapshot;
            snapshot.cursor = EventCursor {
                service: self.service.clone(),
                revision: 2,
            };
            Ok(SnapshotSubscription {
                snapshot,
                subscription: bootstrap.subscription,
            })
        }

        fn cancel(&self, _request: &RequestId) -> Result<Cancellation, BackendError> {
            Err(BackendError::new(ErrorCode::Unsupported, "unused"))
        }
    }

    #[test]
    fn busy_resync_applies_backoff_and_resets_on_reconnect() {
        let service = ServiceId {
            backend: BackendId::parse("local").unwrap(),
            epoch: 1,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let fake = FakeBackend::new(service, &workspace);
        let handle: octarium_api::BackendHandle = fake.clone();

        let mut observer = WorkspaceObserver::subscribe(&handle, workspace).unwrap();
        assert!(observer.is_refreshing());
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), 1);
        assert_eq!(observer.resync_attempts, 1);
        assert!(observer.resync_retry_at.is_some());

        // Polling before the backoff expires does not hit snapshot_subscribe again.
        assert!(!observer.poll(&handle));
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), 1);

        // Once the first deadline passes and backend is still busy, backoff advances.
        std::thread::sleep(Duration::from_millis(60));
        assert!(!observer.poll(&handle));
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), 2);
        assert_eq!(observer.resync_attempts, 2);

        // Immediately polling again is suppressed by the 100ms backoff window.
        assert!(!observer.poll(&handle));
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), 2);

        // Once the backend recovers and the deadline passes, reconnect resets backoff state.
        fake.busy.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(110));
        assert!(observer.poll(&handle));
        assert_eq!(fake.subscribes.load(Ordering::SeqCst), 3);
        assert!(observer.is_healthy());
        assert_eq!(observer.resync_attempts, 0);
        assert!(observer.resync_retry_at.is_none());
    }
}
