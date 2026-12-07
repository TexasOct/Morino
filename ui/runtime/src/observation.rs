//! Business-free workspace observation stream backed by the acquired workspace lane.

use octarium_api::{
    BackendError, BackendHandle, BackendSnapshot, ErrorCode, ServiceId, Subscription,
    SubscriptionPoll, WorkspaceKey,
    events::BackendEvent,
    identity::{EventCursor, ResourceKey},
    snapshots::RegistrySnapshot,
};
use octarium_ui_workspace::selection::validate_snapshot;

const EVENT_QUOTA: usize = 64;

pub struct WorkspaceObserver {
    workspace: WorkspaceKey,
    service: ServiceId,
    cursor: Option<EventCursor>,
    snapshot: Option<BackendSnapshot>,
    subscription: Option<Subscription<BackendEvent>>,
    resync: bool,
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

    fn connect_stream(&mut self, backend: &BackendHandle) -> Result<(), BackendError> {
        if let Some(error) = &self.observation_error {
            return Err(error.clone());
        }
        match self.connect_stream_inner(backend) {
            Ok(()) => Ok(()),
            Err(error) if error.code == ErrorCode::Busy => Err(error),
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
        self.service.validate_service(&snapshot.cursor.service)?;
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
    }

    pub fn poll(&mut self, backend: &BackendHandle) -> bool {
        if self.observation_error.is_some() || self.closed {
            return false;
        }
        if self.resync {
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
