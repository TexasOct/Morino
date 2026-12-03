//! Window-scoped file and directory creation, independent of popup mounts.
use std::{rc::Rc, time::Instant};

use nsh_core::prelude::*;
use octarium_api::{BackendError, ErrorCode, ServiceId, files::operations::FileOperationIntent};
use octarium_ui_theme::style::ColorRole;

use crate::{
    TreeProjectionItem, TreeProjectionKey, TreeProjectionKind,
    browser::{FilesIntent, FilesScope},
    create_receipts::{CreateReceipts, Inspection, Progress, ReceiptFields},
    view::{
        FileCopy,
        files::{CreateTarget, FileCreateKind, form::CreateFields},
        new_file::{NewFilePhase, can_edit},
    },
};

#[cfg(test)]
mod tests;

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

/// Nonblocking handle to one preparation. Confirmation cannot replace its target.
pub trait Preparation {
    fn progress(&self) -> Result<Option<PreparationSnapshot>, BackendError>;
    fn confirm(&self, name: String, kind: FileCreateKind) -> Result<(), BackendError>;
    fn withdraw(&self);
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
    receipt_fields: ReceiptFields,
    /// Cleanup must not read signals after their reactive owner is disposed.
    custody: Rc<std::cell::RefCell<Option<Rc<dyn Preparation>>>>,
}
impl Fields {
    fn new() -> Self {
        let custody = Rc::new(std::cell::RefCell::new(None::<Rc<dyn Preparation>>));
        let cleanup_custody = custody.clone();
        cleanup(move || {
            if let Some(ticket) = cleanup_custody.borrow_mut().take() {
                ticket.withdraw();
            }
        });
        Self {
            form: CreateFields::default(),
            report: signal(Report::default()),
            receipt_fields: ReceiptFields::default(),
            custody,
        }
    }
    fn open(
        &self,
        service: ServiceId,
        target: CreateTarget,
        parent_key: TreeProjectionKey,
        restore_focus: Rc<dyn Fn()>,
        ticket: Rc<dyn Preparation>,
    ) -> Naming {
        self.form.reset();
        self.report.set(Report::default());
        *self.custody.borrow_mut() = Some(ticket.clone());
        Naming {
            token: Rc::new(()),
            receipts: self
                .receipt_fields
                .start(target.scope.clone(), parent_key.clone()),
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
    ticket: Rc<dyn Preparation>,
    pub value: Signal<String>,
    pub composing: Signal<bool>,
    pub visible: Signal<bool>,
    report: Signal<Report>,
    receipts: CreateReceipts,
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
            self.receipts
                .status(copy, report.execution.as_ref())
                .unwrap_or_else(|| {
                    let phase = match report.phase {
                        Some(PreparationPhase::Ready) => NewFilePhase::Ready,
                        Some(PreparationPhase::Confirming | PreparationPhase::Executing) => {
                            NewFilePhase::Pending
                        }
                        Some(PreparationPhase::Finished) => NewFilePhase::Finished,
                        Some(PreparationPhase::Capturing) | None => NewFilePhase::Capturing,
                    };
                    self.value
                        .with(|name| phase.status(copy, name, report.error.as_ref()))
                })
        })
    }
}

impl Naming {
    pub fn execution(&self) -> Option<Progress> {
        self.report
            .with_untracked(|report| report.execution.clone())
    }

    pub fn check_visible(&self) -> Memo<bool> {
        self.receipts.check_visible()
    }

    pub fn check_enabled(&self) -> Memo<bool> {
        let receipts = self.receipts.clone();
        let report = self.report;
        let composing = self.composing;
        computed(move || {
            report.with(|r| receipts.check_enabled(composing.get(), r.execution.as_ref()))
        })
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
pub struct CreateController {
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
    pub fn active(&self) -> ReadSignal<Option<Naming>> {
        self.active.read_only()
    }

    /// Resolve the lexical parent in the captured projection, never in a
    /// freshly selected workspace at confirm time.
    pub fn resolve_parent(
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

    pub fn start(
        &self,
        service: ServiceId,
        target: CreateTarget,
        parent_key: TreeProjectionKey,
        restore_focus: Rc<dyn Fn()>,
        prepare: impl FnOnce() -> Result<Rc<dyn Preparation>, BackendError>,
    ) -> Result<(), BackendError> {
        if self
            .active
            .with_untracked(|f| f.as_ref().is_some_and(|f| !f.receipts.completed()))
        {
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

    pub fn is_current(&self, token: &Rc<()>) -> bool {
        self.active.with_untracked(|f| {
            f.as_ref()
                .is_some_and(|f| f.visible.get_untracked() && Rc::ptr_eq(&f.token, token))
        })
    }

    pub fn submit(&self, blocked: bool, current: impl Fn(&ServiceId, &CreateTarget) -> bool) {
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

    pub fn dismiss(&self, should_restore: impl FnOnce(&ServiceId, &CreateTarget) -> bool) {
        let Some(file) = self.active.get_untracked() else {
            return;
        };
        if file.form.hide() {
            file.ticket.withdraw();
            if should_restore(&file.service, &file.target) {
                (file.restore_focus)();
            }
        }
    }

    pub fn resume(
        &self,
        can_show: impl FnOnce() -> bool,
        current: impl Fn(&ServiceId, &CreateTarget) -> bool,
    ) -> bool {
        let Some(mut file) = self.active.get_untracked() else {
            return false;
        };
        let has_original = file.receipts.has_original();
        if !has_original && !file.target_current(&current) {
            return false;
        }
        if can_show() && !file.visible.get_untracked() {
            file.token = Rc::new(());
            batch(|| {
                self.active.set(Some(file.clone()));
                file.form.show(has_original);
            });
        }
        true
    }

    pub fn inspect(
        &self,
        blocked: impl FnOnce() -> bool,
        submit: impl FnOnce(FileOperationIntent) -> Result<Inspection, BackendError>,
    ) {
        let Some(file) = self.active.get_untracked() else {
            return;
        };
        if file.visible.get_untracked() && !blocked() {
            file.receipts.inspect(
                file.composing.get_untracked(),
                file.execution().as_ref(),
                submit,
            );
        }
    }

    pub fn tick(
        &self,
        blocked: impl FnOnce() -> bool,
        current: impl Fn(&ServiceId, &CreateTarget) -> bool,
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
        file.receipts.poll(
            next.execution.as_ref(),
            previous.execution.as_ref(),
            scope_current,
            refresh,
        );
        let release_unsent = !file.visible.get_untracked()
            && next.phase == Some(PreparationPhase::Finished)
            && !file.receipts.has_original();
        if previous != next {
            file.report.set(next);
        }
        if release_unsent {
            self.fields.custody.borrow_mut().take();
            self.active.set(None);
        }
        // A queued Enter belongs to the presentation that queued it.
        if submit_on_ready && self.is_current(&file.token) {
            file.confirm(blocked(), &current);
        }
    }
}
