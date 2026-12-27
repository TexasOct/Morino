//! Single-owner, two-phase navigation. Preparing a buffer never activates it.
//! A ticket owns its receipt until acknowledged/dropped; there is no global drain.
use std::sync::{Arc, Mutex, Weak};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceFileId;
use morino_plugin_sdk::i18n::message::UiText;
use morino_sync::PoisonExt;
/// Window selection captured when the editor open was prepared.
///
/// The shared activation vocabulary owns the shape; Files only names it.
pub use morino_ui_surface::frame::{Intent, Origin};
use morino_ui_surface::frame::{LeafId, OriginFacts};

use super::{Editor, EditorAction, EditorIntent, EditorView};
use crate::browser::FilesScope;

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

enum FileNavigationPoll {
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
    pub workspace: Option<&'a WorkspaceKey>,
    pub service: Option<&'a ServiceId>,
    pub leaf_present: bool,
    pub active_leaf: LeafId,
    pub leaf_selection: &'a dyn Fn() -> (bool, u64),
}

pub struct WindowActivation<'a> {
    pub origin: &'a Origin,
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
    pub origin_is_current: fn(&FileNavigation, &Origin, OriginObservation<'_>) -> bool,
    pub activate: Activate,
    pub poll: fn(&mut FileNavigation, WindowTick<'_>) -> WindowNavigationEffect,
}

pub fn register_window_navigation() -> WindowNavigationRegistration {
    WindowNavigationRegistration {
        open: FileNavigation::new,
        observed: FileNavigation::observed,
        prepare: |navigation, file| {
            if !navigation.is_current() {
                return Err(UiText::from_ref(
                    crate::i18n::FilesMessage::ShellFilesUnavailable,
                ));
            }
            navigation.prepare(file).map_err(UiText::verbatim)
        },
        origin_is_current: |navigation, origin, host| {
            let (close_locked, revision) = (host.leaf_selection)();
            let facts = OriginFacts {
                present: host.leaf_present,
                active: host.active_leaf,
                close_locked,
                revision,
                request: host.request,
                workspace: host.workspace,
                service: host.service,
            };
            !host.navigation_blocked
                && navigation.matches_workspace(host.request, host.workspace)
                && origin.is_current(&facts)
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
    match navigation.poll() {
        FileNavigationPoll::Preparing if (host.origin_is_current)(navigation) => {
            WindowNavigationEffect::Wait
        }
        FileNavigationPoll::Prepared(Ok(opened)) => WindowNavigationEffect::Activate(opened),
        FileNavigationPoll::Prepared(Err(error)) if (host.origin_is_current)(navigation) => {
            WindowNavigationEffect::Report(error)
        }
        FileNavigationPoll::Activating => WindowNavigationEffect::Wait,
        FileNavigationPoll::Activated(result) => {
            (host.release_activation)();
            match result {
                Ok(opened)
                    if (host.origin_is_current)(navigation) && navigation.is_active(&opened) =>
                {
                    WindowNavigationEffect::Publish(opened)
                }
                Ok(_) => WindowNavigationEffect::Discard,
                Err(error) => WindowNavigationEffect::Report(error),
            }
        }
        FileNavigationPoll::Preparing
        | FileNavigationPoll::Prepared(Err(_))
        | FileNavigationPoll::Discarded => WindowNavigationEffect::Discard,
    }
}

impl FileNavigation {
    pub(super) fn new(editor: Editor, scope: FilesScope) -> Self {
        Self {
            editor,
            scope,
            stage: None,
        }
    }

    fn observed(editor: Editor, file: &WorkspaceFileId) -> Option<(Self, Option<OpenedFile>)> {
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

    fn is_current(&self) -> bool {
        self.editor.view().scope.as_ref() == Some(&self.scope)
    }

    fn matches_workspace(&self, request: u64, workspace: Option<&WorkspaceKey>) -> bool {
        request == self.scope.request && workspace == Some(&self.scope.workspace)
    }

    fn prepare(&mut self, file: WorkspaceFileId) -> Result<(), String> {
        self.stage = Some(NavigationStage::Preparing(
            self.editor.prepare_open(self.scope.clone(), file)?,
        ));
        Ok(())
    }

    fn activate(&mut self, opened: OpenedFile) -> Result<bool, String> {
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
    fn is_active(&self, opened: &OpenedFile) -> bool {
        let view = self.editor.view();
        view.scope.as_ref() == Some(&self.scope)
            && view.active.as_ref() == Some(&opened.file)
            && view.contains_document(&opened.file, opened.incarnation)
    }

    fn poll(&mut self) -> FileNavigationPoll {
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
    pub state: Weak<Mutex<TicketState>>,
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
