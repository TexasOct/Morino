//! Settlement of an original create operation, independent of popup lifetime.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::{
    BackendError, ErrorCode,
    files::operations::{
        FileCreateObservation, FileOperationIntent, FileOperationRecord, FileOperationStatus,
    },
};
use octarium_ui_theme::style::ColorRole;

use crate::{
    TreeProjectionKey,
    browser::{FilesIntent, FilesScope},
    view::{
        FileCopy,
        new_file::{
            OriginalExecution, OriginalReceipt, RefreshCreatedDirectory, can_check_original,
        },
    },
};

#[cfg(test)]
mod tests;

/// Completion of an executor is not evidence of filesystem success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub finished: bool,
    pub original: Option<FileOperationIntent>,
    pub observation: Option<FileCreateObservation>,
    pub error: Option<BackendError>,
}

#[derive(Clone, Debug)]
pub enum InspectProgress {
    Queued,
    Refused(BackendError),
    Inspecting(Box<Progress>),
}

/// Polls one already submitted inspection. It cannot submit another request.
pub type Inspection = Box<dyn Fn() -> InspectProgress>;

#[derive(Clone, Default, PartialEq, Eq)]
struct Receipts {
    original: Option<FileOperationIntent>,
    receipt: Option<Box<FileOperationRecord>>,
    observation: Option<FileCreateObservation>,
    checking: bool,
    error: Option<BackendError>,
}

impl Receipts {
    fn adopt(&mut self, progress: &Progress) -> Result<(), BackendError> {
        if let Some(intent) = &progress.original {
            intent.validate()?;
            if self.original.as_ref().is_some_and(|known| known != intent) {
                return Err(inconsistent(
                    "The receipt names another original submission",
                ));
            }
            self.original = Some(intent.clone());
        }
        if let Some(observation) = &progress.observation {
            if let FileCreateObservation::Record { record } = observation {
                record.validate()?;
                if self.original.as_ref() != Some(&record.intent) {
                    return Err(inconsistent(
                        "The receipt differs from the original submission",
                    ));
                }
                if let Some(previous) = &self.receipt {
                    if record.revision < previous.revision {
                        return Ok(());
                    }
                    if (record.revision == previous.revision || terminal(&previous.status))
                        && record != previous
                    {
                        return Err(inconsistent("The receipt changed its confirmed evidence"));
                    }
                }
                self.receipt = Some(record.clone());
            }
            self.observation = Some(observation.clone());
        }
        Ok(())
    }
}
fn terminal(status: &FileOperationStatus) -> bool {
    !matches!(
        status,
        FileOperationStatus::Prepared | FileOperationStatus::InFlight
    )
}
fn inconsistent(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::Conflict, detail)
}

/// Allocate the signal once at window scope, not on each popup mount.
#[derive(Clone, Copy)]
pub struct ReceiptFields(Signal<Receipts>);

impl Default for ReceiptFields {
    fn default() -> Self {
        Self(signal(Receipts::default()))
    }
}

impl ReceiptFields {
    pub fn start(self, scope: FilesScope, parent: TreeProjectionKey) -> CreateReceipts {
        self.0.set(Receipts::default());
        CreateReceipts {
            state: self.0,
            query: Rc::default(),
            refresh: Rc::new(RefreshCreatedDirectory::new(scope, parent)),
        }
    }
}

/// Retained by the window's create operation, not by individual popup mounts.
#[derive(Clone)]
pub struct CreateReceipts {
    state: Signal<Receipts>,
    query: Rc<RefCell<Option<Inspection>>>,
    refresh: Rc<RefreshCreatedDirectory>,
}

impl CreateReceipts {
    pub fn completed(&self) -> bool {
        self.state.with_untracked(Receipts::completed)
    }

    pub fn has_original(&self) -> bool {
        self.state.with_untracked(|r| r.original.is_some())
    }

    pub fn check_visible(&self) -> Memo<bool> {
        let state = self.state;
        computed(move || state.with(|r| r.original.is_some()))
    }

    pub fn check_enabled(&self, composing: bool, execution: Option<&Progress>) -> bool {
        self.state.with(|r| r.check_enabled(composing, execution))
    }

    pub fn inspect(
        &self,
        composing: bool,
        execution: Option<&Progress>,
        submit: impl FnOnce(FileOperationIntent) -> Result<Inspection, BackendError>,
    ) {
        let mut next = self.state.get_untracked();
        if !next.check_enabled(composing, execution) {
            return;
        }
        let Some(intent) = next.original.clone() else {
            return;
        };
        next.error = None;
        next.checking = true;
        self.state.set(next);
        match submit(intent) {
            Ok(query) => {
                *self.query.borrow_mut() = Some(query);
            }
            Err(error) => self.state.update(|r| {
                r.checking = false;
                r.error = Some(error);
            }),
        }
    }

    pub fn poll(
        &self,
        execution: Option<&Progress>,
        previous: Option<&Progress>,
        current: impl FnOnce(&FilesScope) -> bool,
        refresh: impl FnOnce(FilesIntent),
    ) {
        let mut next = self.state.get_untracked();
        if let Some(execution) = execution
            && Some(execution) != previous
            && let Err(error) = next.adopt(execution)
        {
            next.error = Some(error);
        }
        let progress = self.query.borrow().as_ref().map(|query| query());
        if next.apply_inspection(progress) {
            self.query.borrow_mut().take();
        }
        let completed = next
            .receipt
            .as_ref()
            .is_some_and(|r| matches!(r.status, FileOperationStatus::Completed { .. }));
        if self.state.get_untracked() != next {
            self.state.set(next);
        }
        self.refresh.after_completion(completed, current, refresh);
    }

    pub fn status(
        &self,
        copy: FileCopy,
        execution: Option<&Progress>,
    ) -> Option<(String, ColorRole)> {
        self.state.with(|r| {
            OriginalReceipt {
                has_original: r.original.is_some(),
                receipt: r.receipt.as_deref(),
                observation: r.observation.as_ref(),
                checking: r.checking,
                error: r.error.as_ref(),
                execution: execution.map(|p| OriginalExecution {
                    finished: p.finished,
                    error: p.error.as_ref(),
                }),
            }
            .status(copy)
        })
    }
}

impl Receipts {
    fn completed(&self) -> bool {
        self.receipt
            .as_ref()
            .is_some_and(|r| matches!(r.status, FileOperationStatus::Completed { .. }))
    }

    fn check_enabled(&self, composing: bool, execution: Option<&Progress>) -> bool {
        can_check_original(
            composing,
            self.original.is_some(),
            self.checking,
            execution.is_some_and(|p| p.finished),
        )
    }

    fn apply_inspection(&mut self, progress: Option<InspectProgress>) -> bool {
        let finished = match progress {
            None | Some(InspectProgress::Queued) => false,
            Some(InspectProgress::Refused(error)) => {
                self.error = Some(error);
                true
            }
            Some(InspectProgress::Inspecting(progress)) => match self.adopt(&progress) {
                Ok(()) => {
                    if let Some(error) = progress.error {
                        self.error = Some(error);
                    }
                    progress.finished
                }
                Err(error) => {
                    self.error = Some(error);
                    true
                }
            },
        };
        if finished {
            self.checking = false;
        }
        finished
    }
}
