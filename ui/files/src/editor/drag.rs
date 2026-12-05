//! Authority for moving a mounted editor document between Dock leaves.
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;

use crate::browser::FilesScope;

use super::{ActivationTicket, Editor, EditorAction, EditorIntent, EditorView};

#[derive(Clone, PartialEq)]
pub struct DragAuthority {
    editor: Editor,
    scope: FilesScope,
}

impl DragAuthority {
    pub fn capture(editor: Editor) -> Option<Self> {
        let scope = editor.view().scope?;
        Some(Self { editor, scope })
    }

    pub fn remains_current(&self, editor: Option<&Editor>, observed: Option<&FilesScope>) -> bool {
        editor == Some(&self.editor)
            && self.editor.view().scope.as_ref() == Some(&self.scope)
            && observed == Some(&self.scope)
    }

    pub fn observed_document(
        view: &EditorView,
        workspace: &WorkspaceKey,
        request: u64,
        observed: Option<&FilesScope>,
        file: &WorkspaceFileId,
    ) -> Option<u64> {
        let scope = view.scope.as_ref()?;
        if &scope.workspace != workspace || scope.request != request || observed != Some(scope) {
            return None;
        }
        view.documents
            .iter()
            .find(|document| &document.file == file)
            .map(|document| document.incarnation)
    }

    pub fn prepare(
        &self,
        file: &WorkspaceFileId,
        incarnation: u64,
    ) -> Result<Option<ActivationTicket>, String> {
        if self.is_active(file) {
            return Ok(None);
        }
        self.editor
            .activate_observed(EditorIntent {
                scope: self.scope.clone(),
                file: file.clone(),
                incarnation,
                action: EditorAction::Activate,
            })
            .map(Some)
    }

    pub fn is_active(&self, file: &WorkspaceFileId) -> bool {
        self.editor.view().active.as_ref() == Some(file)
    }
}
