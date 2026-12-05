//! Single-owner, two-phase navigation. Preparing a buffer never activates it.
//! A ticket owns its receipt until acknowledged/dropped; there is no global drain.
use octarium_i18n::message::{MessageId, UiText};
use octarium_sync::PoisonExt;
use octarium_ui_surface::dock::tiling::LeafId;

use super::*;

/// Window selection captured when the editor open was prepared.
pub struct NavigationOrigin {
    pub leaf: LeafId,
    pub restoring: bool,
    pub revision: u64,
}

impl NavigationOrigin {
    pub fn accepts_leaf(&self, present: bool, active: LeafId) -> bool {
        present && (self.restoring || active == self.leaf)
    }

    pub fn accepts_selection(&self, close_locked: bool, revision: u64) -> bool {
        !close_locked && self.revision == revision
    }

    pub fn destination(&self, focus_owner: bool, owner: impl FnOnce() -> Option<LeafId>) -> LeafId {
        if focus_owner && !self.restoring {
            owner().unwrap_or(self.leaf)
        } else {
            self.leaf
        }
    }
}

/// Owns the receipts for one captured editor observation.
pub struct FileNavigation {
    editor: Editor,
    scope: FilesScope,
    stage: Option<NavigationStage>,
}

enum NavigationStage {
    Preparing(OpenTicket),
    Activating(ActivationTicket, OpenedFile),
}

pub enum FileNavigationPoll {
    Preparing,
    Prepared(Result<OpenedFile, String>),
    Activating,
    Activated(Result<OpenedFile, String>),
    Discarded,
}

pub enum WindowNavigationEffect {
    Wait,
    Activate(OpenedFile),
    Publish(OpenedFile),
    Report(String),
    Discard,
}

pub struct WindowTick<'a> {
    pub origin_is_current: &'a dyn Fn(&FileNavigation) -> bool,
    pub release_activation: &'a dyn Fn(),
}

pub struct OriginObservation<'a> {
    pub navigation_blocked: bool,
    pub request: u64,
    pub workspace: Option<&'a octarium_api::WorkspaceKey>,
    pub leaf_present: bool,
    pub active_leaf: LeafId,
    pub leaf_selection: &'a dyn Fn() -> (bool, u64),
}

pub struct WindowActivation<'a> {
    pub origin: &'a NavigationOrigin,
    pub focus_owner: bool,
    pub existing_owner: &'a dyn Fn(&FilesScope, &WorkspaceFileId) -> Option<LeafId>,
    pub can_place: &'a dyn Fn(LeafId, &WorkspaceFileId) -> bool,
}

type Activate =
    fn(&mut FileNavigation, OpenedFile, WindowActivation<'_>) -> Result<Option<LeafId>, String>;
type Prepare = fn(&mut FileNavigation, WorkspaceFileId) -> Result<(), UiText>;
type Observed = fn(Editor, &WorkspaceFileId) -> Option<(FileNavigation, Option<OpenedFile>)>;

#[derive(Clone, Copy)]
pub struct WindowNavigationRegistration {
    pub open: fn(Editor, FilesScope) -> FileNavigation,
    pub observed: Observed,
    pub prepare: Prepare,
    pub origin_is_current: fn(&FileNavigation, &NavigationOrigin, OriginObservation<'_>) -> bool,
    pub activate: Activate,
    pub poll: fn(&mut FileNavigation, WindowTick<'_>) -> WindowNavigationEffect,
}

pub fn register_window_navigation() -> WindowNavigationRegistration {
    WindowNavigationRegistration {
        open: FileNavigation::new,
        observed: FileNavigation::observed,
        prepare: |navigation, file| {
            if !navigation.is_current() {
                return Err(UiText::message(MessageId::ShellFilesUnavailable));
            }
            navigation.prepare(file).map_err(UiText::verbatim)
        },
        origin_is_current: |navigation, origin, host| {
            !host.navigation_blocked
                && navigation.matches_workspace(host.request, host.workspace)
                && origin.accepts_leaf(host.leaf_present, host.active_leaf)
                && {
                    let (close_locked, revision) = (host.leaf_selection)();
                    origin.accepts_selection(close_locked, revision)
                }
                && navigation.is_current()
        },
        activate: |navigation, opened, host| {
            let target = host.origin.destination(host.focus_owner, || {
                (host.existing_owner)(navigation.scope(), &opened.file)
            });
            if !(host.can_place)(target, &opened.file) {
                return Ok(None);
            }
            navigation
                .activate(opened)
                .map(|admitted| admitted.then_some(target))
        },
        poll: poll_window,
    }
}

fn poll_window(navigation: &mut FileNavigation, host: WindowTick<'_>) -> WindowNavigationEffect {
    use FileNavigationPoll as Poll;
    use WindowNavigationEffect as Effect;

    match navigation.poll() {
        Poll::Preparing if (host.origin_is_current)(navigation) => Effect::Wait,
        Poll::Prepared(Ok(opened)) => Effect::Activate(opened),
        Poll::Prepared(Err(error)) if (host.origin_is_current)(navigation) => Effect::Report(error),
        Poll::Activating => Effect::Wait,
        Poll::Activated(result) => {
            (host.release_activation)();
            match result {
                Ok(opened)
                    if (host.origin_is_current)(navigation) && navigation.is_active(&opened) =>
                {
                    Effect::Publish(opened)
                }
                Ok(_) => Effect::Discard,
                Err(error) => Effect::Report(error),
            }
        }
        Poll::Preparing | Poll::Prepared(Err(_)) | Poll::Discarded => Effect::Discard,
    }
}

impl FileNavigation {
    pub fn new(editor: Editor, scope: FilesScope) -> Self {
        Self {
            editor,
            scope,
            stage: None,
        }
    }

    pub fn observed(editor: Editor, file: &WorkspaceFileId) -> Option<(Self, Option<OpenedFile>)> {
        let view = editor.view();
        let scope = view.scope?;
        let opened = view
            .documents
            .iter()
            .find(|document| &document.file == file)
            .map(|document| OpenedFile {
                file: file.clone(),
                incarnation: document.incarnation,
            });
        Some((Self::new(editor, scope), opened))
    }

    pub fn scope(&self) -> &FilesScope {
        &self.scope
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    pub fn is_current(&self) -> bool {
        self.editor.view().scope.as_ref() == Some(&self.scope)
    }

    pub fn matches_workspace(
        &self,
        request: u64,
        workspace: Option<&octarium_api::WorkspaceKey>,
    ) -> bool {
        request == self.scope.request && workspace == Some(&self.scope.workspace)
    }

    pub fn prepare(&mut self, file: WorkspaceFileId) -> Result<(), String> {
        self.stage = Some(NavigationStage::Preparing(
            self.editor.prepare_open(self.scope.clone(), file)?,
        ));
        Ok(())
    }

    pub fn activate(&mut self, opened: OpenedFile) -> Result<bool, String> {
        let view = self.editor.view();
        if view.scope.as_ref() != Some(&self.scope)
            || !view.contains_document(&opened.file, opened.incarnation)
        {
            return Ok(false);
        }
        let ticket = self.editor.activate_observed(EditorIntent {
            scope: self.scope.clone(),
            file: opened.file.clone(),
            incarnation: opened.incarnation,
            action: EditorAction::Activate,
        })?;
        self.stage = Some(NavigationStage::Activating(ticket, opened));
        Ok(true)
    }

    /// Verify the exact document after the host releases its activation reservation.
    pub fn is_active(&self, opened: &OpenedFile) -> bool {
        let view = self.editor.view();
        view.scope.as_ref() == Some(&self.scope)
            && view.active.as_ref() == Some(&opened.file)
            && view.contains_document(&opened.file, opened.incarnation)
    }

    pub fn poll(&mut self) -> FileNavigationPoll {
        let completion = match self.stage.as_ref() {
            Some(NavigationStage::Preparing(ticket)) => {
                let Some(receipt) = ticket.receipt() else {
                    return FileNavigationPoll::Preparing;
                };
                if receipt.scope == self.scope
                    && receipt.token == ticket.token
                    && receipt.requested == ticket.requested
                {
                    FileNavigationPoll::Prepared(receipt.result)
                } else {
                    FileNavigationPoll::Discarded
                }
            }
            Some(NavigationStage::Activating(ticket, opened)) => {
                let Some(result) = ticket.result() else {
                    return FileNavigationPoll::Activating;
                };
                FileNavigationPoll::Activated(result.map(|()| opened.clone()))
            }
            None => return FileNavigationPoll::Discarded,
        };
        self.stage = None;
        completion
    }
}

impl EditorView {
    pub(super) fn contains_document(&self, file: &WorkspaceFileId, incarnation: u64) -> bool {
        self.documents
            .iter()
            .any(|document| &document.file == file && document.incarnation == incarnation)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedFile {
    pub file: WorkspaceFileId,
    pub incarnation: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenReceipt {
    pub token: u64,
    pub scope: FilesScope,
    pub requested: WorkspaceFileId,
    pub result: Result<OpenedFile, String>,
}
/// Not Clone: one App intent owns the outcome. Drop cancels navigation only,
/// never a document, shared edits or an admitted source write.
pub struct OpenTicket {
    pub token: u64,
    pub scope: FilesScope,
    pub requested: WorkspaceFileId,
    pub(super) state: Arc<Mutex<TicketState>>,
}
pub(super) struct TicketState {
    pub alive: bool,
    pub receipt: Option<OpenReceipt>,
}
impl OpenTicket {
    pub fn receipt(&self) -> Option<OpenReceipt> {
        self.state.lock_or_recover().receipt.clone()
    }
}
impl Drop for OpenTicket {
    fn drop(&mut self) {
        let mut state = self.state.lock_or_recover();
        state.alive = false;
        state.receipt = None;
    }
}
/// Once activation is admitted it is not replayed or cancelled. Its unique
/// owner observes the actor's exact scope/incarnation decision before publishing
/// placement. The App holds its navigation reservation until this result.
pub(super) type ActivationState = Arc<Mutex<Option<Result<(), String>>>>;
pub struct ActivationTicket(pub(super) ActivationState);
impl ActivationTicket {
    pub fn result(&self) -> Option<Result<(), String>> {
        self.0.lock_or_recover().clone()
    }
}
pub(super) struct PreparedOpen {
    pub token: u64,
    pub scope: FilesScope,
    pub requested: WorkspaceFileId,
    pub state: std::sync::Weak<Mutex<TicketState>>,
}
impl PreparedOpen {
    pub fn complete(self, result: Result<OpenedFile, String>) {
        if let Some(state) = self.state.upgrade() {
            let mut state = state.lock_or_recover();
            if state.alive {
                state.receipt = Some(OpenReceipt {
                    token: self.token,
                    scope: self.scope,
                    requested: self.requested,
                    result,
                });
            }
        }
    }
}
