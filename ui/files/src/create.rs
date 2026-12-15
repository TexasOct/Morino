//! Window-scoped file and directory creation, independent of popup mounts.
use std::{cell::Cell, rc::Rc, time::Instant};

use nsh_core::prelude::*;
use octarium_api::{BackendError, ErrorCode, ServiceId, files::operations::FileCreateKind};
use octarium_ui_kit::style::ColorRole;

use crate::{
    TreeProjectionItem, TreeProjectionKey, TreeProjectionKind,
    browser::{FilesIntent, FilesScope},
    view::{
        FileCopy,
        files::{CreateTarget, form::CreateFields},
        new_file::{RefreshCreatedDirectory, can_edit, create_feedback, create_status},
    },
};

pub mod coordinator;
mod exchange;
pub(crate) mod receipts;
pub use exchange::{
    CapturedFileDirectory, FileCreateOriginal, FileCreateOutcome, FileCreateTarget,
    PreparedFileCreate,
};
use receipts::Progress;
use receipts::Settlement;
#[cfg(test)]
#[path = "../tests/support/create_requests.rs"]
pub(crate) mod test_requests;
#[cfg(test)]
mod tests;
pub mod window;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreparationPhase {
    Capturing,
    Ready,
    Confirming,
    Executing,
    Finished,
}

#[derive(Clone)]
pub struct PreparationSnapshot {
    pub phase: PreparationPhase,
    pub has_authority: bool,
    pub ready_until: Option<Instant>,
    pub error: Option<BackendError>,
    pub execution: Option<Progress>,
}

/// Nonblocking handle to one preparation. Every callback addresses the same
/// captured ticket, so confirmation cannot replace its target.
pub struct Preparation {
    progress: Box<dyn Fn() -> Result<Option<PreparationSnapshot>, BackendError>>,
    confirm: Box<dyn Fn(String, FileCreateKind) -> Result<(), BackendError>>,
    withdraw: Box<dyn Fn()>,
}

impl Preparation {
    pub fn from_ticket(ticket: coordinator::RootTicket) -> Rc<Self> {
        Self::bind(
            Rc::new(ticket),
            |ticket| {
                Ok(ticket.progress()?.map(|p| PreparationSnapshot {
                    phase: p.phase,
                    has_authority: p.authority.is_some(),
                    ready_until: p.ready_until,
                    error: p.error,
                    execution: p.execution.map(|execution| execution.progress()),
                }))
            },
            coordinator::RootTicket::confirm_kind,
            |ticket| {
                ticket.withdraw();
            },
        )
    }

    pub fn bind<T: 'static>(
        ticket: Rc<T>,
        progress: fn(&T) -> Result<Option<PreparationSnapshot>, BackendError>,
        confirm: fn(&T, String, FileCreateKind) -> Result<(), BackendError>,
        withdraw: fn(&T),
    ) -> Rc<Self> {
        let progress_ticket = ticket.clone();
        let confirm_ticket = ticket.clone();
        Rc::new(Self {
            progress: Box::new(move || progress(&progress_ticket)),
            confirm: Box::new(move |name, kind| confirm(&confirm_ticket, name, kind)),
            withdraw: Box::new(move || withdraw(&ticket)),
        })
    }

    fn progress(&self) -> Result<Option<PreparationSnapshot>, BackendError> {
        (self.progress)()
    }

    fn confirm(&self, name: String, kind: FileCreateKind) -> Result<(), BackendError> {
        (self.confirm)(name, kind)
    }

    fn withdraw(&self) {
        (self.withdraw)();
    }
}

#[derive(Clone, PartialEq, Eq, Default)]
struct Report {
    phase: Option<PreparationPhase>,
    has_authority: bool,
    until: Option<std::time::Instant>,
    error: Option<BackendError>,
    execution: Option<Progress>,
}
#[derive(Clone)]
struct Fields {
    form: CreateFields,
    report: Signal<Report>,
    /// Cleanup must not read signals after their reactive owner is disposed.
    custody: Rc<std::cell::RefCell<Option<Rc<Preparation>>>>,
}
impl Fields {
    fn new() -> Self {
        let custody = Rc::new(std::cell::RefCell::new(None::<Rc<Preparation>>));
        let cleanup_custody = custody.clone();
        cleanup(move || {
            if let Some(ticket) = cleanup_custody.borrow_mut().take() {
                ticket.withdraw();
            }
        });
        Self {
            form: CreateFields::default(),
            report: signal(Report::default()),
            custody,
        }
    }
    fn open(
        &self,
        service: ServiceId,
        target: CreateTarget,
        parent_key: TreeProjectionKey,
        restore_focus: Rc<dyn Fn()>,
        ticket: Rc<Preparation>,
    ) -> Naming {
        self.form.reset();
        self.report.set(Report::default());
        *self.custody.borrow_mut() = Some(ticket.clone());
        Naming {
            token: Rc::new(()),
            refresh: Rc::new(RefreshCreatedDirectory::new(
                target.scope.clone(),
                parent_key.clone(),
            )),
            mounts: Rc::default(),
            service,
            target,
            parent_key,
            restore_focus,
            ticket,
            value: self.form.name.value,
            composing: self.form.name.composing,
            visible: self.form.visible,
            form: self.form,
            report: self.report,
        }
    }
}
#[derive(Clone)]
pub struct Naming {
    pub token: Rc<()>,
    service: ServiceId,
    target: CreateTarget,
    parent_key: TreeProjectionKey,
    restore_focus: Rc<dyn Fn()>,
    ticket: Rc<Preparation>,
    pub value: Signal<String>,
    pub composing: Signal<bool>,
    pub visible: Signal<bool>,
    report: Signal<Report>,
    refresh: Rc<RefreshCreatedDirectory>,
    mounts: Rc<Cell<usize>>,
    form: CreateFields,
}
impl Naming {
    pub fn kind(&self) -> FileCreateKind {
        self.target.create_kind
    }

    pub fn anchor(&self) -> (&FilesScope, &TreeProjectionKey) {
        (&self.target.scope, &self.parent_key)
    }

    pub fn editable(&self) -> Memo<bool> {
        let report = self.report;
        let confirming = self.form.confirming;
        computed(move || {
            !confirming.get()
                && report.with(|r| {
                    matches!(
                        r.phase,
                        None | Some(PreparationPhase::Capturing | PreparationPhase::Ready)
                    )
                })
        })
    }

    pub fn ready(&self) -> Memo<bool> {
        let report = self.report;
        let confirming = self.form.confirming;
        computed(move || {
            report.with(|r| {
                let ready_until = if r.phase == Some(PreparationPhase::Ready) && r.has_authority {
                    r.until
                } else {
                    None
                };
                can_edit(confirming.get(), ready_until)
            })
        })
    }
    pub fn status(&self, copy: FileCopy) -> (String, ColorRole) {
        self.report.with(|report| {
            let settlement = report.execution.as_ref().and_then(Progress::settlement);
            let preparing = matches!(
                report.phase,
                None | Some(PreparationPhase::Capturing | PreparationPhase::Ready)
            );
            self.value.with(|name| {
                create_status(
                    copy,
                    preparing,
                    name,
                    report.error.as_ref(),
                    report.phase == Some(PreparationPhase::Finished),
                    settlement,
                )
            })
        })
    }

    pub fn feedback(
        &self,
        _copy: FileCopy,
    ) -> Option<(
        octarium_i18n::message::UiText,
        octarium_ui_kit::design::FeedbackLevel,
    )> {
        self.report.with(|report| {
            let settlement = report.execution.as_ref().and_then(Progress::settlement);
            create_feedback(
                report.error.as_ref(),
                report.phase == Some(PreparationPhase::Finished),
                settlement,
            )
        })
    }

    pub fn execution(&self) -> Option<Progress> {
        self.report
            .with_untracked(|report| report.execution.clone())
    }

    /// Only a mounted presentation may restore focus on success.
    pub fn mount(&self) {
        let mounts = self.mounts.clone();
        mounts.set(mounts.get() + 1);
        cleanup(move || mounts.set(mounts.get() - 1));
    }

    fn target_current(&self, current: &impl Fn(&ServiceId, &CreateTarget) -> bool) -> bool {
        current(&self.service, &self.target)
    }

    fn confirm(&self, blocked: bool, current: &impl Fn(&ServiceId, &CreateTarget) -> bool) {
        if blocked || !self.form.confirmable(!self.form.confirming.get_untracked()) {
            return;
        }
        if !self.target_current(current) {
            self.ticket.withdraw();
            self.report.update(|r| {
                r.error = Some(BackendError::new(
                    ErrorCode::StaleRevision,
                    "The captured directory changed; dismiss and reopen",
                ))
            });
            return;
        }
        self.form.confirming.set(true);
        if let Err(error) = self.ticket.confirm(self.value.get_untracked(), self.kind()) {
            self.form.confirming.set(false);
            self.report.update(|r| r.error = Some(error));
        }
    }
}

/// The window is the lifetime owner; disposable presentations only observe it.
#[derive(Clone)]
struct CreateController {
    active: Signal<Option<Naming>>,
    fields: Fields,
}

impl Default for CreateController {
    fn default() -> Self {
        Self {
            active: signal_with(None, SignalEquals::Never),
            fields: Fields::new(),
        }
    }
}

impl CreateController {
    fn active(&self) -> ReadSignal<Option<Naming>> {
        self.active.read_only()
    }

    /// Resolve the lexical parent in the captured projection, never in a
    /// freshly selected workspace at confirm time.
    fn resolve_parent(
        target: &CreateTarget,
        tree: Option<&TreeProjectionItem>,
    ) -> Result<(String, TreeProjectionKey), BackendError> {
        fn find(root: &TreeProjectionItem, parent: &std::path::Path) -> Option<TreeProjectionKey> {
            if root.path.as_relative_path() == parent
                && matches!(root.kind, TreeProjectionKind::Directory)
            {
                return Some(root.key.clone());
            }
            root.children.iter().find_map(|child| find(child, parent))
        }
        let parent = target.parent_relative().ok_or_else(|| {
            BackendError::new(
                ErrorCode::InvalidInput,
                "The selected target has no lexical parent",
            )
        })?;
        let key = tree
            .and_then(|root| find(root, std::path::Path::new(&parent)))
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::StaleRevision,
                    "The lexical parent is no longer projected",
                )
            })?;
        Ok((parent, key))
    }

    fn start(
        &self,
        service: ServiceId,
        target: CreateTarget,
        parent_key: TreeProjectionKey,
        restore_focus: Rc<dyn Fn()>,
        prepare: impl FnOnce() -> Result<Rc<Preparation>, BackendError>,
    ) -> Result<(), BackendError> {
        if self.active.with_untracked(Option::is_some) {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "The captured file target is unavailable",
            ));
        }
        let ticket = prepare()?;
        batch(|| {
            self.active.set(Some(self.fields.open(
                service,
                target,
                parent_key,
                restore_focus,
                ticket,
            )));
        });
        Ok(())
    }

    fn is_current(&self, token: &Rc<()>) -> bool {
        self.active.with_untracked(|f| {
            f.as_ref()
                .is_some_and(|f| f.visible.get_untracked() && Rc::ptr_eq(&f.token, token))
        })
    }

    fn submit(&self, blocked: bool, current: impl Fn(&ServiceId, &CreateTarget) -> bool) {
        let Some(file) = self.active.get_untracked() else {
            return;
        };
        if !file.form.confirmable(file.editable().get_untracked()) || blocked {
            return;
        }
        if file
            .report
            .with_untracked(|r| matches!(r.phase, None | Some(PreparationPhase::Capturing)))
        {
            file.form.confirming.set(true);
        } else {
            file.confirm(blocked, &current);
        }
    }

    fn dismiss(&self, should_restore: impl FnOnce(&ServiceId, &CreateTarget) -> bool) {
        let Some(file) = self.active.get_untracked() else {
            return;
        };
        if file.form.hide() {
            file.ticket.withdraw();
            if file
                .report
                .with_untracked(|r| r.phase == Some(PreparationPhase::Finished))
            {
                self.release();
            }
            if should_restore(&file.service, &file.target) {
                (file.restore_focus)();
            }
        }
    }

    fn release(&self) {
        self.fields.custody.borrow_mut().take();
        self.active.set(None);
    }

    fn tick(
        &self,
        blocked: impl FnOnce() -> bool,
        current: impl Fn(&ServiceId, &CreateTarget) -> bool,
        can_restore_focus: impl FnOnce() -> bool,
        scope_current: impl FnOnce(&FilesScope) -> bool,
        refresh: impl FnOnce(FilesIntent),
    ) {
        let Some(file) = self.active.get_untracked() else {
            return;
        };
        if !file.target_current(&current) {
            file.ticket.withdraw();
            // Native composition still owns marked text until its end event.
            file.form.invalidate();
        }
        let next = match file.ticket.progress() {
            Ok(Some(p)) => Report {
                phase: Some(p.phase),
                has_authority: p.has_authority,
                until: p.ready_until,
                error: p.error,
                execution: p.execution,
            },
            Ok(None) => Report::default(),
            Err(error) => Report {
                phase: Some(PreparationPhase::Finished),
                error: Some(error),
                ..Default::default()
            },
        };
        let previous = file.report.get_untracked();
        let became_ready = next.phase == Some(PreparationPhase::Ready)
            && matches!(previous.phase, None | Some(PreparationPhase::Capturing));
        let submit_on_ready = file.form.advance(
            became_ready,
            matches!(
                next.phase,
                Some(PreparationPhase::Ready | PreparationPhase::Finished)
            ),
        );
        let finished = next.phase == Some(PreparationPhase::Finished);
        let succeeded = matches!(
            next.execution.as_ref().and_then(Progress::settlement),
            Some(Settlement::Succeeded)
        );
        file.refresh
            .after_completion(succeeded, scope_current, refresh);
        if finished
            && (!file.visible.get_untracked() || succeeded && !file.composing.get_untracked())
        {
            let restore = file.mounts.get() > 0
                && self.is_current(&file.token)
                && file.target_current(&current)
                && can_restore_focus();
            file.form.hide();
            self.release();
            if restore {
                (file.restore_focus)();
            }
            return;
        }
        if previous != next {
            file.report.set(next);
        }
        // A queued Enter belongs to the presentation that queued it.
        if submit_on_ready && self.is_current(&file.token) {
            file.confirm(blocked(), &current);
        }
    }
}
