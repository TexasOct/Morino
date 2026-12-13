//! Exact close receipts survive editor detachment and document retirement.
#[cfg(test)]
mod tests;
use std::sync::{Arc, Mutex};

use octarium_domain::workspace::WorkspaceFileId;
use octarium_sync::PoisonExt;
use octarium_ui_surface::frame::close::{CloseDecision, CloseJob, CloseProgress};

use super::{Editor, EditorAction};

pub fn confirms_close(editor: &Editor, file: &WorkspaceFileId, incarnation: u64) -> bool {
    editor.view().contains_document(file, incarnation)
}

pub fn register_close(
    editor: Editor,
    file: WorkspaceFileId,
    incarnation: u64,
) -> Result<Box<dyn CloseJob>, String> {
    let receipt = editor.close_retained(file, incarnation)?;
    Ok(Box::new(FileJob { editor, receipt }))
}

struct FileJob {
    editor: Editor,
    receipt: FileClose,
}

impl CloseJob for FileJob {
    fn poll(&self) -> CloseProgress {
        match self.receipt.status() {
            CloseStatus::Closed => CloseProgress::Closed,
            CloseStatus::Failed(error) => CloseProgress::Failed(error),
            CloseStatus::Cancelled => CloseProgress::Cancelled,
            CloseStatus::Pending | CloseStatus::DecisionRequired => CloseProgress::Pending,
        }
    }

    fn confirm(&self) -> Result<(), String> {
        Err("a file close needs a save/discard decision".to_owned())
    }

    fn cancel(&self) -> Result<(), String> {
        self.decide(CloseDecision::KeepOpen)
    }

    fn needs_decision(&self) -> bool {
        self.receipt.status() == CloseStatus::DecisionRequired
    }

    fn decide(&self, decision: CloseDecision) -> Result<(), String> {
        let action = match decision {
            CloseDecision::Save => EditorAction::SaveAndClose,
            CloseDecision::Discard => EditorAction::DiscardAndClose,
            CloseDecision::KeepOpen => EditorAction::CancelClose,
        };
        self.receipt.decide(&self.editor, action)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseStatus {
    Pending,
    DecisionRequired,
    Closed,
    Cancelled,
    Failed(String),
}

#[derive(Clone)]
pub struct FileClose(pub(super) Arc<Mutex<CloseStatus>>);
impl FileClose {
    pub fn status(&self) -> CloseStatus {
        self.0.lock_or_recover().clone()
    }
    pub fn decide(&self, editor: &Editor, action: EditorAction) -> Result<(), String> {
        if !matches!(
            action,
            EditorAction::SaveAndClose | EditorAction::DiscardAndClose | EditorAction::CancelClose
        ) {
            return Err("Not a file close decision".into());
        }
        {
            let status = self.0.lock_or_recover();
            if *status != CloseStatus::DecisionRequired {
                return Err("File is not awaiting a close decision".into());
            }
            // Admitted commands run on this thread and may write this status,
            // so the guard must be released before the decision is submitted.
        }
        editor.send(super::Command::CloseDecision(self.clone(), action))
    }
    pub(super) fn set(&self, status: CloseStatus) {
        *self.0.lock_or_recover() = status;
    }
}

pub(super) struct TrackedClose {
    pub file: octarium_domain::workspace::WorkspaceFileId,
    pub incarnation: u64,
    pub scope: crate::browser::FilesScope,
    pub execute: super::Execute,
    pub receipt: FileClose,
    pub decision_submitted: bool,
}
