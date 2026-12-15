//! Window registration for the mounted file-name flow.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::{BackendError, ErrorCode, ServiceId, WorkspaceKey};

use crate::TreeProjectionKey;
use crate::browser::FilesView;
use crate::browser::{FilesIntent, FilesScope};
use crate::create::{CreateController, Naming, Preparation, coordinator};
use crate::view::files::CreateTarget;

/// One frame's creation facts, owned.
///
/// A window builds this snapshot instead of lending itself out, so a caller may
/// hold it across a callback or an await without keeping the window borrowed.
#[derive(Clone)]
pub struct Observation {
    pub connected: bool,
    pub composing: bool,
    pub request: u64,
    pub workspace: Option<WorkspaceKey>,
    pub service: Option<ServiceId>,
    pub files: FilesView,
}

impl Observation {
    fn accepts(&self, service: &ServiceId, target: &CreateTarget) -> bool {
        self.connected
            && !self.composing
            && self.request == target.scope.request
            && self.workspace.as_ref() == Some(&target.scope.workspace)
            && self.service.as_ref() == Some(service)
            && target.current_in(&self.files)
    }
}

pub struct Start {
    pub scope: FilesScope,
    pub service: ServiceId,
    pub target: CreateTarget,
    pub blocked: bool,
    pub connection_available: bool,
    pub observation: Observation,
}

pub struct AdmittedStart {
    service: ServiceId,
    target: CreateTarget,
    parent: String,
    key: TreeProjectionKey,
}

type Current<'a> = dyn Fn(&ServiceId, &CreateTarget) -> bool + 'a;

pub struct Tick<'a> {
    pub blocked: &'a dyn Fn() -> bool,
    pub current: &'a Current<'a>,
    pub can_restore_focus: &'a dyn Fn() -> bool,
    pub scope_current: &'a dyn Fn(&FilesScope) -> bool,
    pub refresh: &'a dyn Fn(FilesIntent),
}

type PrepareAction<'a> = dyn FnMut(String) -> Result<coordinator::RootTicket, BackendError> + 'a;
type StartAction =
    dyn Fn(AdmittedStart, Rc<dyn Fn()>, &mut PrepareAction<'_>) -> Result<(), BackendError>;
type SubmitAction = dyn Fn(bool, &Current<'_>);
type DismissAction = dyn Fn(&Current<'_>);
type CurrentAction = dyn Fn(&Rc<()>) -> bool;

#[derive(Clone)]
pub struct Registration {
    active: ReadSignal<Option<Naming>>,
    pub admit: fn(Start) -> Result<AdmittedStart, BackendError>,
    pub start: Rc<StartAction>,
    pub accepts: fn(Observation, &ServiceId, &CreateTarget) -> bool,
    pub is_current: Rc<CurrentAction>,
    pub submit: Rc<SubmitAction>,
    pub dismiss: Rc<DismissAction>,
    pub tick: Rc<dyn Fn(Tick<'_>)>,
}

impl Registration {
    pub fn active(&self) -> ReadSignal<Option<Naming>> {
        self.active
    }
}

pub fn register() -> Registration {
    let controller = CreateController::default();
    let active = controller.active();
    let start = controller.clone();
    let current = controller.clone();
    let submit = controller.clone();
    let dismiss = controller.clone();
    Registration {
        active,
        admit: |action| {
            if action.blocked
                || action.scope != action.target.scope
                || !action.observation.accepts(&action.service, &action.target)
            {
                return Err(BackendError::new(
                    ErrorCode::StaleRevision,
                    "The captured file target is unavailable",
                ));
            }
            if !action.connection_available {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "The connection is unavailable",
                ));
            }
            let (parent, key) = CreateController::resolve_parent(
                &action.target,
                action.observation.files.tree.as_ref(),
            )?;
            Ok(AdmittedStart {
                service: action.service,
                target: action.target,
                parent,
                key,
            })
        },
        start: Rc::new(move |admitted, restore_focus, prepare| {
            start.start(
                admitted.service,
                admitted.target,
                admitted.key,
                restore_focus,
                || prepare(admitted.parent).map(Preparation::from_ticket),
            )
        }),
        accepts: |host, service, target| host.accepts(service, target),
        is_current: Rc::new(move |token| current.is_current(token)),
        submit: Rc::new(move |blocked, current| submit.submit(blocked, current)),
        dismiss: Rc::new(move |restore| dismiss.dismiss(restore)),
        tick: Rc::new(move |host| {
            controller.tick(
                host.blocked,
                host.current,
                host.can_restore_focus,
                host.scope_current,
                host.refresh,
            )
        }),
    }
}
