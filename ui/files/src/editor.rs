//! Retained workspace file editors, independent of session selection. The actor
//! owns canonical buffers and FileResource; transport/draft IO runs separately.
//!
//! Source I/O comes through [`source::SourceFiles`], which the client adapts
//! its acquired workspace lane to; draft recovery and the ordered draft writer
//! use the existing `FilesClientPersistence` directly.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use octarium_api::{DraftScope, SessionKey, WorkspaceKey, files::FilesClientPersistence};
use octarium_domain::files::FileDraft;
use octarium_domain::workspace::WorkspaceFileId;

use crate::browser::FilesScope;

mod access;
mod closing;
mod document;
mod navigation;
use closing::TrackedClose;
pub use closing::{CloseStatus, FileClose, confirms_close, register_close};
mod drag;
pub use drag::DragAuthority;
use navigation::{ActivationState, PreparedOpen, TicketState};
pub use navigation::{
    ActivationTicket, FileNavigation, Intent, NavigationOrigin, OpenReceipt, OpenTicket,
    OpenedFile, OriginObservation, WindowActivation, WindowNavigationEffect,
    WindowNavigationRegistration, WindowTick, register_window_navigation,
};
pub mod draft_scope;
pub mod restore;
pub mod source;

use document::Document;
pub use document::{DocumentImage, DocumentView};
use octarium_sync::PoisonExt;
use source::SourceFiles;

type Execute = Arc<dyn Fn(access::Operation) -> Result<access::Reply, String> + Send + Sync>;

/// The window's saved and observed reader identities are inputs to Files'
/// draft namespace choice. They confer no authority to open a file.
pub struct DraftReaders<'a> {
    pub sessions: &'a [SessionKey],
    pub first_in_empty_dock: Option<&'a SessionKey>,
    pub saved_open: Vec<SessionKey>,
}

pub struct WorkspaceRegistration<'a> {
    editors: &'a Mutex<HashMap<WorkspaceKey, Editor>>,
    authority: &'a Arc<AtomicU64>,
}

impl<'a> WorkspaceRegistration<'a> {
    pub fn new(
        editors: &'a Mutex<HashMap<WorkspaceKey, Editor>>,
        authority: &'a Arc<AtomicU64>,
    ) -> Self {
        Self { editors, authority }
    }

    pub fn reattach(
        &self,
        scope: &FilesScope,
        source: impl FnOnce() -> Arc<dyn SourceFiles>,
    ) -> Result<Option<Result<(), String>>, String> {
        let editor = self
            .editors
            .lock()
            .map_err(|_| "Editor registry unavailable")?
            .get(&scope.workspace)
            .cloned();
        Ok(editor.map(|editor| editor.attach(scope.clone(), source())))
    }

    pub fn start(
        &self,
        scope: &FilesScope,
        readers: DraftReaders<'_>,
        drafts: impl FnOnce(DraftScope) -> Result<Arc<dyn FilesClientPersistence>, String>,
        source: impl FnOnce() -> Arc<dyn SourceFiles>,
    ) -> Result<(), String> {
        let draft_scope = draft_scope::resolve(
            &scope.workspace,
            readers.sessions,
            readers.first_in_empty_dock,
            readers.saved_open,
        );
        let drafts = drafts(draft_scope)?;
        let editor = Editor::start(scope.clone(), source(), drafts, self.authority.clone())?;
        self.editors
            .lock()
            .map_err(|_| "Editor registry unavailable")?
            .insert(scope.workspace.clone(), editor);
        Ok(())
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct EditorView {
    pub scope: Option<FilesScope>,
    pub documents: Vec<DocumentView>,
    pub active: Option<WorkspaceFileId>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAction {
    Activate,
    Save,
    CheckDisk,
    Close,
    SaveAndClose,
    DiscardAndClose,
    CancelClose,
    ReloadConflict,
    OverwriteConflict,
    Recreate,
    RetryLoad,
}

pub struct EditorIntent {
    pub scope: FilesScope,
    pub file: WorkspaceFileId,
    pub incarnation: u64,
    pub action: EditorAction,
}

struct Edit {
    file: WorkspaceFileId,
    incarnation: u64,
    revision: u64,
    text: String,
}

enum Command {
    Attach(FilesScope, Execute),
    SetDrafts(Arc<dyn FilesClientPersistence>),
    Detach,
    Open(FilesScope, WorkspaceFileId),
    Prepare(PreparedOpen),
    Activate(EditorIntent, ActivationState),
    Action(EditorIntent),
    Close(EditorIntent, FileClose),
    CloseDecision(FileClose, EditorAction),
    CloseRetained(WorkspaceFileId, u64, FileClose),
    CheckArchive(SyncSender<bool>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchiveAdmission {
    Open,
    Checking,
    Archived,
}

/// Freezes editor admission until the original archive operation returns.
pub struct ArchiveGuard(Editor);

impl ArchiveGuard {
    pub fn commit(self) {
        *self.0.0.archive.lock_or_recover() = ArchiveAdmission::Archived;
    }
}

impl Drop for ArchiveGuard {
    fn drop(&mut self) {
        let mut admission = self.0.0.archive.lock_or_recover();
        if *admission == ArchiveAdmission::Checking {
            *admission = ArchiveAdmission::Open;
        }
    }
}

struct Shared {
    workspace: WorkspaceKey,
    authority: Arc<AtomicU64>,
    actor: Mutex<Option<Actor>>,
    pending: Mutex<Vec<Command>>,
    wake: Arc<tokio::sync::Notify>,
    archive: Mutex<ArchiveAdmission>,
    edits: Arc<Mutex<HashMap<WorkspaceFileId, Edit>>>,
    view: Mutex<EditorView>,
    view_version: AtomicU64,
    sequence: AtomicU64,
    open_sequence: AtomicU64,
    last_disk_check: Mutex<Option<Instant>>,
}

#[derive(Clone)]
pub struct Editor(Arc<Shared>);
impl PartialEq for Editor {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Editor {}
impl std::hash::Hash for Editor {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&Arc::as_ptr(&self.0), state);
    }
}

impl Editor {
    /// Start one workspace's editor. `source` is this observation's source I/O;
    /// `authority` is the connection's request fence every command checks.
    pub fn start(
        scope: FilesScope,
        source: Arc<dyn SourceFiles>,
        drafts: Arc<dyn FilesClientPersistence>,
        authority: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        Self::spawn(scope, access::execute(source), drafts, authority)
    }

    fn spawn(
        scope: FilesScope,
        execute: Execute,
        drafts: Arc<dyn FilesClientPersistence>,
        authority: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        let wake = Arc::new(tokio::sync::Notify::new());
        let shared = Arc::new(Shared {
            workspace: scope.workspace.clone(),
            authority: authority.clone(),
            actor: Mutex::new(None),
            pending: Mutex::new(Vec::new()),
            wake: wake.clone(),
            archive: Mutex::new(ArchiveAdmission::Open),
            edits: Arc::new(Mutex::new(HashMap::new())),
            view: Mutex::new(EditorView::default()),
            view_version: AtomicU64::new(0),
            sequence: AtomicU64::new(0),
            open_sequence: AtomicU64::new(0),
            last_disk_check: Mutex::new(None),
        });
        let load_drafts = drafts.clone();
        let load_workspace = scope.workspace.clone();
        type DraftRestoreResult = Result<(Vec<FileDraft>, Vec<String>), String>;
        let make_actor = move |weak: std::sync::Weak<Shared>,
                               runtime: Option<tokio::runtime::Handle>,
                               actor_wake: Option<Arc<tokio::sync::Notify>>,
                               restored: Option<DraftRestoreResult>| {
            let mut actor = Actor {
                retained_scope: scope.clone(),
                scope: Some(scope),
                authority,
                execute,
                drafts,
                documents: Vec::new(),
                selection_eligible: HashSet::new(),
                active: None,
                error: None,
                sequence: 0,
                pending_opens: HashMap::new(),
                source_in_flight: 0,
                prepared: HashMap::new(),
                activation_results: Vec::new(),
                preparation_results: Vec::new(),
                closes: Vec::new(),
                weak,
                runtime,
                wake: actor_wake,
            };
            // Restore client-owned buffers even if their source was deleted;
            // no file-tree click or session selection is needed after restart.
            if let Some(scope) = actor.scope.clone() {
                let loaded = restored.unwrap_or_else(|| {
                    actor
                        .drafts
                        .load_workspace(&scope.workspace)
                        .map_err(|e| e.to_string())
                });
                match loaded {
                    Ok((drafts, warnings)) => {
                        if !warnings.is_empty() {
                            actor.error = Some(warnings.join("\n"));
                        }
                        for draft in drafts {
                            if actor
                                .documents
                                .iter()
                                .any(|document| document.file == draft.file_id)
                            {
                                continue;
                            }
                            actor.sequence += 1;
                            match Document::new(
                                scope.workspace.clone(),
                                draft.file_id.clone(),
                                actor.sequence,
                                actor.drafts.clone(),
                                draft_completion(
                                    &actor.weak,
                                    draft.file_id.clone(),
                                    actor.sequence,
                                ),
                            ) {
                                Ok(mut document) => {
                                    document.set_wake(actor.wake.clone());
                                    document.outcome(Ok(access::Reply::Restored(0, draft)));
                                    if actor.active.is_none() {
                                        actor.active = Some(document.file.clone());
                                    }
                                    actor.selection_eligible.insert(document.incarnation);
                                    actor.documents.push(document);
                                }
                                Err(error) => actor.error = Some(error),
                            }
                        }
                    }
                    Err(error) => actor.error = Some(error),
                }
            }
            actor
        };

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let task_handle = handle.clone();
            let starting = shared.clone();
            handle.spawn(async move {
                let restored = task_handle
                    .spawn_blocking(move || {
                        load_drafts
                            .load_workspace(&load_workspace)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                let actor = make_actor(
                    Arc::downgrade(&starting),
                    Some(task_handle.clone()),
                    Some(wake.clone()),
                    Some(restored),
                );
                install(&starting, actor);
            });
            return Ok(Self(shared));
        }

        let actor = make_actor(Arc::downgrade(&shared), None, None, None);
        install(&shared, actor);
        Ok(Self(shared))
    }

    /// Re-attach retained buffers to a new observation's source I/O.
    pub fn attach(&self, scope: FilesScope, source: Arc<dyn SourceFiles>) -> Result<(), String> {
        self.send(Command::Attach(scope, access::execute(source)))
    }
    /// Update the draft persistence adapter (e.g. once an owning session is
    /// established for an initially empty workspace).
    pub fn set_drafts(&self, drafts: Arc<dyn FilesClientPersistence>) -> Result<(), String> {
        self.send(Command::SetDrafts(drafts))
    }
    pub fn detach(&self) {
        let _ = self.send(Command::Detach);
    }
    pub fn open(&self, scope: FilesScope, file: WorkspaceFileId) -> Result<(), String> {
        self.send(Command::Open(scope, file))
    }
    /// Resolve/load without activating. The unique ticket is the only receipt
    /// owner; dropping it abandons navigation, not shared document custody.
    pub fn prepare_open(
        &self,
        scope: FilesScope,
        file: WorkspaceFileId,
    ) -> Result<OpenTicket, String> {
        let token = self
            .0
            .open_sequence
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| "Editor open token exhausted".to_owned())?
            + 1;
        let state = Arc::new(Mutex::new(TicketState {
            alive: true,
            receipt: None,
        }));
        self.send(Command::Prepare(PreparedOpen {
            token,
            scope: scope.clone(),
            requested: file.clone(),
            state: Arc::downgrade(&state),
        }))?;
        Ok(OpenTicket {
            token,
            scope,
            requested: file,
            state,
        })
    }
    /// Exact actor acknowledgement for a navigation reservation. Mailbox
    /// admission alone is never presented as completed activation.
    pub fn activate_observed(&self, intent: EditorIntent) -> Result<ActivationTicket, String> {
        if intent.action != EditorAction::Activate {
            return Err("Expected activation intent".into());
        }
        let result = Arc::new(Mutex::new(None));
        self.send(Command::Activate(intent, result.clone()))?;
        Ok(ActivationTicket(result))
    }
    pub fn submit(&self, intent: EditorIntent) -> Result<(), String> {
        self.send(Command::Action(intent))
    }

    /// Re-stat loaded open documents after wake or refocus (active first),
    /// coalesced with a 2-second cooldown.
    pub fn check_open_documents_on_disk(&self, scope: &FilesScope) -> usize {
        const COOLDOWN: Duration = Duration::from_secs(2);
        if self.0.workspace != scope.workspace
            || self.0.authority.load(Ordering::Acquire) != scope.request
        {
            return 0;
        }
        let now = Instant::now();
        if self
            .0
            .last_disk_check
            .lock_or_recover()
            .is_some_and(|at| now.saturating_duration_since(at) < COOLDOWN)
        {
            return 0;
        }
        let (active, targets): (Option<WorkspaceFileId>, Vec<(WorkspaceFileId, u64)>) = {
            let view = self.0.view.lock_or_recover();
            if view.scope.as_ref() != Some(scope) {
                return 0;
            }
            let targets = view
                .documents
                .iter()
                .filter(|doc| doc.loaded && !doc.loading && !doc.saving && !doc.close_requested)
                .map(|doc| (doc.file.clone(), doc.incarnation))
                .collect();
            (view.active.clone(), targets)
        };
        if targets.is_empty() {
            return 0;
        }
        let mut ordered = targets;
        ordered.sort_by_key(|(file, _)| Some(file) != active.as_ref());
        let mut sent = 0;
        for (file, incarnation) in ordered {
            if self
                .submit(EditorIntent {
                    scope: scope.clone(),
                    file,
                    incarnation,
                    action: EditorAction::CheckDisk,
                })
                .is_ok()
            {
                sent += 1;
            }
        }
        if sent > 0 {
            *self.0.last_disk_check.lock_or_recover() = Some(now);
        }
        sent
    }
    /// Admission is not completion. The returned receipt is updated only by the
    /// document owner, including after workspace observation detaches.
    pub fn close(&self, mut intent: EditorIntent) -> Result<FileClose, String> {
        intent.action = EditorAction::Close;
        let receipt = FileClose(Arc::new(Mutex::new(CloseStatus::Pending)));
        self.send(Command::Close(intent, receipt.clone()))?;
        Ok(receipt)
    }
    /// Close an exact retained buffer, including one parked by navigation.
    pub fn close_retained(
        &self,
        file: WorkspaceFileId,
        incarnation: u64,
    ) -> Result<FileClose, String> {
        let receipt = FileClose(Arc::new(Mutex::new(CloseStatus::Pending)));
        self.send(Command::CloseRetained(file, incarnation, receipt.clone()))?;
        Ok(receipt)
    }
    /// Run off the UI thread. The FIFO probe sees admitted commands and edits
    /// before the caller may release the workspace's source lane.
    pub fn prepare_archive(&self) -> Result<ArchiveGuard, String> {
        let (reply, result) = mpsc::sync_channel(1);
        {
            let mut admission = self.0.archive.lock_or_recover();
            if *admission == ArchiveAdmission::Archived {
                // A restored workspace can be archived again without opening
                // it. The retained editor is already fenced in that case.
                return Ok(ArchiveGuard(self.clone()));
            }
            if *admission != ArchiveAdmission::Open {
                return Err("File editor is not ready to archive".into());
            }
            *admission = ArchiveAdmission::Checking;
        }
        self.admit(Command::CheckArchive(reply));
        let guard = ArchiveGuard(self.clone());
        if result.recv_timeout(Duration::from_secs(2)) != Ok(true) {
            return Err(
                "Save or close edited files and wait for file operations before archiving".into(),
            );
        }
        Ok(guard)
    }

    fn send(&self, command: Command) -> Result<(), String> {
        let admission = self.0.archive.lock_or_recover();
        if *admission != ArchiveAdmission::Open
            && !(*admission == ArchiveAdmission::Archived
                && matches!(&command, Command::Attach(..)))
        {
            return Err("Workspace is being archived or is already archived".into());
        }
        let scope = match &command {
            Command::Attach(scope, _) | Command::Open(scope, _) => Some(scope),
            Command::Action(intent) | Command::Activate(intent, _) | Command::Close(intent, _) => {
                Some(&intent.scope)
            }
            Command::Prepare(intent) => Some(&intent.scope),
            Command::Detach
            | Command::SetDrafts(_)
            | Command::CloseDecision(..)
            | Command::CloseRetained(..)
            | Command::CheckArchive(_) => None,
        };
        if scope.is_some_and(|scope| {
            scope.workspace != self.0.workspace
                || scope.request != self.0.authority.load(Ordering::Acquire)
        }) {
            return Err("Workspace observation changed; use the current editor".into());
        }
        self.admit(command);
        Ok(())
    }

    /// Admitted commands run on the caller while the workspace actor exists,
    /// and queue only for the window before asynchronous draft restore builds
    /// it. Both sides serialize on the same lock, so the order of admission is
    /// the order of execution.
    fn admit(&self, command: Command) {
        {
            let mut slot = self.0.actor.lock_or_recover();
            match slot.as_mut() {
                Some(actor) => {
                    // Edits and commands shared one mailbox before, and edits
                    // were applied first. Keep that order: a command must see
                    // the buffer the caller already wrote.
                    let mut edits = self.0.edits.lock_or_recover();
                    actor.apply_edits(&mut edits);
                    drop(edits);
                    actor.command(command);
                    actor.remove_closed();
                    // A receipt must never run ahead of the view that explains
                    // it, so publish before the caller can observe completion.
                    publish(&self.0, actor);
                }
                None => self.0.pending.lock_or_recover().push(command),
            }
        }
        self.0.wake.notify_one();
    }
    pub fn edit(
        &self,
        file: WorkspaceFileId,
        incarnation: u64,
        text: String,
    ) -> Result<u64, String> {
        self.admit_edit(None, file, incarnation, text)?
            .ok_or_else(|| {
                "This editor was closed; reopen the file before applying this text".into()
            })
    }

    /// The retained native host may edit only its acknowledged active document.
    /// Validate under the mailbox lock, before the actor can detach or retire it.
    pub(crate) fn edit_active(
        &self,
        scope: &FilesScope,
        file: WorkspaceFileId,
        incarnation: u64,
        text: String,
    ) -> Result<Option<u64>, String> {
        self.admit_edit(Some(scope), file, incarnation, text)
    }

    fn admit_edit(
        &self,
        scope: Option<&FilesScope>,
        file: WorkspaceFileId,
        incarnation: u64,
        text: String,
    ) -> Result<Option<u64>, String> {
        let admission = self.0.archive.lock_or_recover();
        if *admission != ArchiveAdmission::Open {
            return Err("Workspace is being archived or is already archived".into());
        }
        let mut edits = self
            .0
            .edits
            .lock()
            .map_err(|_| "Editor mailbox unavailable")?;
        let view = self.0.view.lock().map_err(|_| "Editor view unavailable")?;
        let allowed = if let Some(scope) = scope {
            view.active.as_ref() == Some(&file)
                && self
                    .observed_document(&view, scope, &file, incarnation)
                    .is_some_and(|document| document.editable)
        } else {
            view.documents
                .iter()
                .any(|document| document.file == file && document.incarnation == incarnation)
        };
        if !allowed {
            return Ok(None);
        }
        let revision = self.0.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        edits.insert(
            file.clone(),
            Edit {
                file,
                incarnation,
                revision,
                text,
            },
        );
        self.0.wake.notify_one();
        drop(edits);
        drop(view);
        let mut slot = self.0.actor.lock_or_recover();
        if let Some(actor) = slot.as_mut() {
            let mut edits = self.0.edits.lock_or_recover();
            actor.apply_edits(&mut edits);
            drop(edits);
            publish(&self.0, actor);
        }
        drop(slot);
        Ok(Some(revision))
    }

    pub(crate) fn document_activation(
        &self,
        scope: &FilesScope,
        file: &WorkspaceFileId,
        incarnation: u64,
    ) -> Option<bool> {
        let view = self.0.view.lock_or_recover();
        self.observed_document(&view, scope, file, incarnation)?;
        Some(view.active.as_ref() == Some(file))
    }

    fn observed_document<'a>(
        &self,
        view: &'a EditorView,
        scope: &FilesScope,
        file: &WorkspaceFileId,
        incarnation: u64,
    ) -> Option<&'a DocumentView> {
        if view.scope.as_ref() != Some(scope)
            || scope.request != self.0.authority.load(Ordering::Acquire)
        {
            return None;
        }
        view.documents.iter().find(|document| {
            document.workspace == scope.workspace
                && &document.file == file
                && document.incarnation == incarnation
        })
    }

    pub fn view(&self) -> EditorView {
        self.0.view.lock_or_recover().clone()
    }

    /// Monotonically increases whenever the published `EditorView` changes.
    pub fn view_version(&self) -> u64 {
        self.0.view_version.load(Ordering::Acquire)
    }

    /// Reads the published active file for this observation without copying documents.
    pub fn active_file(&self, scope: &FilesScope) -> Option<WorkspaceFileId> {
        let view = self.0.view.lock_or_recover();
        if view.scope.as_ref() == Some(scope) {
            view.active.clone()
        } else {
            None
        }
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        &self.0.workspace
    }
}

struct Outcome {
    file: WorkspaceFileId,
    incarnation: u64,
    scope: FilesScope,
    result: Result<access::Reply, String>,
}

struct Actor {
    scope: Option<FilesScope>,
    retained_scope: FilesScope,
    authority: Arc<AtomicU64>,
    execute: Execute,
    drafts: Arc<dyn FilesClientPersistence>,
    documents: Vec<Document>,
    // Prepared buffers retain custody but gain fallback eligibility only after
    // explicit activation. Incarnation keys cannot admit a later reopened file.
    selection_eligible: HashSet<u64>,
    active: Option<WorkspaceFileId>,
    error: Option<String>,
    sequence: u64,
    pending_opens: HashMap<WorkspaceFileId, u64>,
    source_in_flight: usize,
    prepared: HashMap<u64, PreparedOpen>,
    activation_results: Vec<(ActivationState, Result<(), String>)>,
    preparation_results: Vec<(PreparedOpen, Result<OpenedFile, String>)>,
    closes: Vec<TrackedClose>,
    weak: std::sync::Weak<Shared>,
    runtime: Option<tokio::runtime::Handle>,
    wake: Option<Arc<tokio::sync::Notify>>,
}

impl Actor {
    fn begin_close(
        &mut self,
        scope: FilesScope,
        file: WorkspaceFileId,
        incarnation: u64,
        receipt: FileClose,
    ) {
        if self
            .closes
            .iter()
            .any(|c| c.file == file && c.incarnation == incarnation)
        {
            receipt.set(CloseStatus::Failed(
                "A close is already pending for this file".into(),
            ));
            return;
        }
        let Some(index) = self
            .documents
            .iter()
            .position(|d| d.file == file && d.incarnation == incarnation)
        else {
            receipt.set(CloseStatus::Failed("File incarnation changed".into()));
            return;
        };
        self.closes.push(TrackedClose {
            file: file.clone(),
            incarnation,
            scope: scope.clone(),
            execute: self.execute.clone(),
            receipt,
            decision_submitted: false,
        });
        if let Some(operation) = self.documents[index].action(EditorAction::Close) {
            self.run(scope, file, incarnation, operation);
        }
    }
    fn apply_edits(&mut self, edits: &mut HashMap<WorkspaceFileId, Edit>) {
        for (_, edit) in edits.drain() {
            if let Some(document) = self.documents.iter_mut().find(|document| {
                document.file == edit.file && document.incarnation == edit.incarnation
            }) {
                document.edit(edit.text, edit.revision);
            }
        }
    }
    fn command(&mut self, command: Command) {
        self.prepared
            .retain(|_, pending| pending.state.strong_count() > 0);
        match command {
            Command::CheckArchive(reply) => {
                let ready = self.source_in_flight == 0
                    && self.closes.is_empty()
                    && self.documents.iter().all(|document| {
                        let state = document.view();
                        !state.dirty && !state.saving && !state.loading && !state.close_requested
                    });
                let _ = reply.send(ready);
            }
            Command::CloseRetained(file, incarnation, receipt) => {
                self.begin_close(self.retained_scope.clone(), file, incarnation, receipt);
            }
            Command::Close(intent, receipt) => {
                if self.scope.as_ref() != Some(&intent.scope)
                    || self.authority.load(Ordering::Acquire) != intent.scope.request
                    || self
                        .closes
                        .iter()
                        .any(|c| c.file == intent.file && c.incarnation == intent.incarnation)
                {
                    receipt.set(CloseStatus::Failed(
                        "File observation changed or a close is already pending".into(),
                    ));
                    return;
                }
                let Some(index) = self
                    .documents
                    .iter()
                    .position(|d| d.file == intent.file && d.incarnation == intent.incarnation)
                else {
                    receipt.set(CloseStatus::Failed("File incarnation changed".into()));
                    return;
                };
                self.closes.push(TrackedClose {
                    file: intent.file.clone(),
                    incarnation: intent.incarnation,
                    scope: intent.scope.clone(),
                    execute: self.execute.clone(),
                    receipt,
                    decision_submitted: false,
                });
                if let Some(operation) = self.documents[index].action(EditorAction::Close) {
                    self.run(intent.scope, intent.file, intent.incarnation, operation);
                }
            }
            Command::CloseDecision(receipt, action) => {
                let Some(close) = self
                    .closes
                    .iter_mut()
                    .find(|c| Arc::ptr_eq(&c.receipt.0, &receipt.0))
                else {
                    return;
                };
                close.decision_submitted = true;
                let (scope, file, incarnation) =
                    (close.scope.clone(), close.file.clone(), close.incarnation);
                let Some(document) = self
                    .documents
                    .iter_mut()
                    .find(|d| d.file == file && d.incarnation == incarnation)
                else {
                    return;
                };
                let operation = document.action(action);
                if let Some(operation) = operation {
                    self.run(scope, file, incarnation, operation);
                }
                if action == EditorAction::CancelClose {
                    receipt.set(CloseStatus::Cancelled);
                    self.closes
                        .retain(|c| !Arc::ptr_eq(&c.receipt.0, &receipt.0));
                }
            }
            Command::Attach(scope, execute)
                if self.authority.load(Ordering::Acquire) == scope.request =>
            {
                self.pending_opens.clear();
                self.fail_prepared("Workspace observation changed");
                self.retained_scope = scope.clone();
                self.scope = Some(scope);
                self.execute = execute;
                self.error = None;
            }
            Command::SetDrafts(drafts) => {
                self.drafts = drafts.clone();
                for document in &mut self.documents {
                    document.set_drafts(drafts.clone());
                }
            }
            Command::Detach => {
                self.scope = None;
                self.execute = Arc::new(|_| Err("Editor detached".into()));
                self.pending_opens.clear();
                self.fail_prepared("Editor detached");
            }
            Command::Open(scope, file)
                if self.scope.as_ref() == Some(&scope)
                    && self.authority.load(Ordering::Acquire) == scope.request =>
            {
                if self.pending_opens.contains_key(&file) {
                    return;
                }
                let Some(sequence) = self.sequence.checked_add(1) else {
                    self.error = Some("Editor operation sequence exhausted".into());
                    return;
                };
                self.sequence = sequence;
                self.pending_opens.insert(file.clone(), sequence);
                self.run(
                    scope,
                    file.clone(),
                    sequence,
                    access::Operation::Resolve(file),
                );
            }
            Command::Prepare(pending) => {
                if self.scope.as_ref() != Some(&pending.scope)
                    || self.authority.load(Ordering::Acquire) != pending.scope.request
                {
                    pending.complete(Err("Workspace observation changed".into()));
                    return;
                }
                let Some(sequence) = self.sequence.checked_add(1) else {
                    pending.complete(Err("Editor operation sequence exhausted".into()));
                    return;
                };
                self.sequence = sequence;
                self.run(
                    pending.scope.clone(),
                    pending.requested.clone(),
                    sequence,
                    access::Operation::Resolve(pending.requested.clone()),
                );
                self.prepared.insert(sequence, pending);
            }
            Command::Activate(intent, result) => {
                let accepted = self.scope.as_ref() == Some(&intent.scope)
                    && self.authority.load(Ordering::Acquire) == intent.scope.request
                    && self
                        .documents
                        .iter()
                        .any(|d| d.file == intent.file && d.incarnation == intent.incarnation);
                if accepted {
                    self.selection_eligible.insert(intent.incarnation);
                    self.active = Some(intent.file);
                }
                // Publish acknowledgement only after the corresponding view.
                self.activation_results.push((
                    result,
                    if accepted {
                        Ok(())
                    } else {
                        Err("Editor activation identity changed".into())
                    },
                ));
            }
            Command::Action(intent)
                if self.scope.as_ref() == Some(&intent.scope)
                    && self.authority.load(Ordering::Acquire) == intent.scope.request =>
            {
                if intent.action == EditorAction::Activate {
                    if self.documents.iter().any(|document| {
                        document.file == intent.file && document.incarnation == intent.incarnation
                    }) {
                        self.selection_eligible.insert(intent.incarnation);
                        self.active = Some(intent.file);
                    }
                    return;
                }
                let Some(index) = self.documents.iter().position(|document| {
                    document.file == intent.file && document.incarnation == intent.incarnation
                }) else {
                    return;
                };
                let operation = self.documents[index].action(intent.action);
                if let Some(operation) = operation {
                    self.run(
                        intent.scope,
                        intent.file,
                        self.documents[index].incarnation,
                        operation,
                    );
                }
                self.remove_closed();
            }
            _ => {}
        }
    }
    fn run(
        &mut self,
        scope: FilesScope,
        file: WorkspaceFileId,
        incarnation: u64,
        operation: access::Operation,
    ) {
        let execute = self
            .closes
            .iter()
            .find(|c| c.file == file && c.incarnation == incarnation)
            .map(|c| c.execute.clone())
            .unwrap_or_else(|| self.execute.clone());
        self.source_in_flight += 1;
        let weak = self.weak.clone();
        if let Some(handle) = &self.runtime {
            handle.spawn_blocking(move || {
                let result = execute(operation);
                complete_outcome(
                    &weak,
                    Outcome {
                        file,
                        incarnation,
                        scope,
                        result,
                    },
                );
            });
            return;
        }
        // An admitted write is run exactly once, including if observation moves.
        // Its result belongs to the retained document, never a reopened tab.
        let fallback = operation.failed("Unable to start file IO worker".into());
        let failed_file = file.clone();
        let failed_scope = scope.clone();
        let worker_weak = weak.clone();
        if let Err(error) = thread::Builder::new()
            .name("octarium-editor-io".into())
            .spawn(move || {
                let result = execute(operation);
                complete_outcome(
                    &worker_weak,
                    Outcome {
                        file,
                        incarnation,
                        scope,
                        result,
                    },
                );
            })
        {
            // The caller already holds the actor lock here, so the failure is
            // applied in place rather than re-entered through the lock.
            let Some(shared) = weak.upgrade() else { return };
            apply_outcome(
                &shared,
                self,
                Outcome {
                    file: failed_file,
                    incarnation,
                    scope: failed_scope,
                    result: fallback.map(Ok).unwrap_or_else(|| Err(error.to_string())),
                },
            );
        }
    }
    fn fail_prepared(&mut self, error: &str) {
        for (_, pending) in self.prepared.drain() {
            pending.complete(Err(error.to_owned()));
        }
    }
    fn outcome(&mut self, outcome: Outcome) {
        if let Some(pending) = self.prepared.remove(&outcome.incarnation) {
            if outcome.file != pending.requested
                || outcome.scope != pending.scope
                || self.scope.as_ref() != Some(&pending.scope)
                || self.authority.load(Ordering::Acquire) != pending.scope.request
            {
                pending.complete(Err("Workspace observation changed".into()));
                return;
            }
            let result = match outcome.result {
                Ok(access::Reply::Resolved(canonical)) => {
                    self.prepare_document(&outcome.scope, canonical)
                }
                Ok(_) => Err("Unexpected file resolution response".into()),
                Err(error) => Err(error),
            };
            // The receipt must never race ahead of its observed document.
            self.preparation_results.push((pending, result));
            return;
        }
        if self.pending_opens.get(&outcome.file) == Some(&outcome.incarnation) {
            self.pending_opens.remove(&outcome.file);
            if self.scope.as_ref() != Some(&outcome.scope)
                || self.authority.load(Ordering::Acquire) != outcome.scope.request
            {
                return;
            }
            match outcome.result {
                Ok(access::Reply::Resolved(canonical)) => {
                    if let Some(document) = self
                        .documents
                        .iter()
                        .find(|document| document.file == canonical)
                    {
                        self.selection_eligible.insert(document.incarnation);
                        self.active = Some(canonical);
                        return;
                    }
                    let Some(sequence) = self.sequence.checked_add(1) else {
                        self.error = Some("Editor operation sequence exhausted".into());
                        return;
                    };
                    self.sequence = sequence;
                    let mut document = match Document::new(
                        outcome.scope.workspace.clone(),
                        canonical.clone(),
                        sequence,
                        self.drafts.clone(),
                        draft_completion(&self.weak, canonical.clone(), sequence),
                    ) {
                        Ok(mut document) => {
                            document.set_wake(self.wake.clone());
                            document
                        }
                        Err(error) => {
                            self.error = Some(error);
                            return;
                        }
                    };
                    let load = document.load();
                    let incarnation = document.incarnation;
                    self.selection_eligible.insert(incarnation);
                    self.active = Some(canonical.clone());
                    self.documents.push(document);
                    if let Some(load) = load {
                        self.run(outcome.scope, canonical, incarnation, load);
                    }
                }
                Ok(_) => self.error = Some("Unexpected file resolution response".into()),
                Err(error) => self.error = Some(error),
            }
            return;
        }
        let Some(index) = self.documents.iter().position(|document| {
            document.file == outcome.file && document.incarnation == outcome.incarnation
        }) else {
            return;
        };
        if matches!(&outcome.result, Ok(access::Reply::Stat(..)))
            && (self.scope.as_ref() != Some(&outcome.scope)
                || self.authority.load(Ordering::Acquire) != outcome.scope.request)
        {
            return;
        }
        if let Some(next) = self.documents[index].outcome(outcome.result) {
            self.run(outcome.scope, outcome.file, outcome.incarnation, next);
        }
        self.remove_closed();
    }
    fn prepare_document(
        &mut self,
        scope: &FilesScope,
        file: WorkspaceFileId,
    ) -> Result<OpenedFile, String> {
        if let Some(document) = self.documents.iter().find(|d| d.file == file) {
            return Ok(OpenedFile {
                file,
                incarnation: document.incarnation,
            });
        }
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("Editor document sequence exhausted")?;
        let mut document = Document::new(
            scope.workspace.clone(),
            file.clone(),
            self.sequence,
            self.drafts.clone(),
            draft_completion(&self.weak, file.clone(), self.sequence),
        )?;
        document.set_wake(self.wake.clone());
        let load = document.load();
        let incarnation = document.incarnation;
        self.documents.push(document);
        if let Some(load) = load {
            self.run(scope.clone(), file.clone(), incarnation, load);
        }
        Ok(OpenedFile { file, incarnation })
    }
    fn remove_closed(&mut self) {
        for close in &self.closes {
            if let Some(document) = self
                .documents
                .iter()
                .find(|d| d.file == close.file && d.incarnation == close.incarnation)
            {
                let view = document.view();
                close.receipt.set(if document.closed {
                    CloseStatus::Closed
                } else if view.close_requested
                    && !view.saving
                    && !document.close_retiring()
                    && !close.decision_submitted
                {
                    // A fresh close must allow discard/retry despite a prior save error.
                    CloseStatus::DecisionRequired
                } else if view.saving || document.close_retiring() {
                    // A previous resource error is still visible while retrying
                    // a save or retiring its recovery draft. Await that receipt.
                    CloseStatus::Pending
                } else if let Some(error) = view.error {
                    CloseStatus::Failed(error)
                } else if view.close_requested && !view.saving && !document.close_retiring() {
                    CloseStatus::DecisionRequired
                } else {
                    CloseStatus::Pending
                });
            }
        }
        self.closes.retain(|c| {
            !matches!(
                c.receipt.status(),
                CloseStatus::Closed | CloseStatus::Cancelled | CloseStatus::Failed(_)
            )
        });
        self.documents.retain(|document| !document.closed);
        self.selection_eligible.retain(|incarnation| {
            self.documents
                .iter()
                .any(|document| document.incarnation == *incarnation)
        });
        if self.active.is_some()
            && !self
                .documents
                .iter()
                .any(|document| Some(&document.file) == self.active.as_ref())
        {
            self.active = self
                .documents
                .iter()
                .rfind(|document| self.selection_eligible.contains(&document.incarnation))
                .map(|document| document.file.clone());
        }
    }
    fn view(&self) -> EditorView {
        EditorView {
            scope: self.scope.clone(),
            documents: self.documents.iter().map(Document::view).collect(),
            active: self.active.clone(),
            error: self.error.clone(),
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        if Arc::strong_count(&self.0) != 1 {
            return;
        }
        let shared = self.0.clone();
        let _ = thread::Builder::new()
            .name("octarium-editor-finalize".into())
            .spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    let saving = {
                        let slot = shared.actor.lock_or_recover();
                        slot.as_ref()
                            .is_some_and(|actor| actor.documents.iter().any(Document::saving))
                    };
                    if !saving || std::time::Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                let mut slot = shared.actor.lock_or_recover();
                let Some(mut actor) = slot.take() else { return };
                drop(slot);
                let mut edits = shared.edits.lock_or_recover();
                actor.apply_edits(&mut edits);
                drop(edits);
                actor.fail_prepared("Editor stopped");
                for (pending, value) in actor.preparation_results.drain(..) {
                    pending.complete(value);
                }
                for (result, value) in actor.activation_results.drain(..) {
                    *result.lock_or_recover() = Some(value);
                }
                for document in &mut actor.documents {
                    document.persist();
                }
            });
    }
}

/// Publish the observed view and settle receipts. A receipt must never run
/// ahead of the view that explains it, so this is the only place either is
/// released to a caller.
/// Deliver a completed draft operation to the document that staged it.
fn apply_draft_receipt(
    weak: &std::sync::Weak<Shared>,
    file: &WorkspaceFileId,
    incarnation: u64,
    receipt: document::DraftResult,
) {
    let Some(shared) = weak.upgrade() else { return };
    let mut slot = shared.actor.lock_or_recover();
    let Some(actor) = slot.as_mut() else { return };
    let Some(document) = actor
        .documents
        .iter_mut()
        .find(|document| document.file == *file && document.incarnation == incarnation)
    else {
        return;
    };
    document.receive(receipt);
    actor.remove_closed();
    publish(&shared, actor);
}

fn draft_completion(
    weak: &std::sync::Weak<Shared>,
    file: WorkspaceFileId,
    incarnation: u64,
) -> Arc<dyn Fn(document::DraftResult) + Send + Sync> {
    let weak = weak.clone();
    Arc::new(move |receipt| apply_draft_receipt(&weak, &file, incarnation, receipt))
}

/// Install a restored actor and drain commands admitted before it existed.
fn install(shared: &Arc<Shared>, actor: Actor) {
    let mut slot = shared.actor.lock_or_recover();
    *slot = Some(actor);
    let Some(actor) = slot.as_mut() else { return };
    {
        let mut edits = shared.edits.lock_or_recover();
        actor.apply_edits(&mut edits);
    }
    {
        let mut pending = shared.pending.lock_or_recover();
        for command in pending.drain(..) {
            actor.command(command);
        }
    }
    actor.remove_closed();
    publish(shared, actor);
}

/// Apply a completed source operation. Callers must not hold the actor lock.
fn complete_outcome(weak: &std::sync::Weak<Shared>, outcome: Outcome) {
    let Some(shared) = weak.upgrade() else { return };
    let mut slot = shared.actor.lock_or_recover();
    if let Some(actor) = slot.as_mut() {
        apply_outcome(&shared, actor, outcome);
    }
}

/// Apply a completed source operation to an actor the caller already owns.
fn apply_outcome(shared: &Shared, actor: &mut Actor, outcome: Outcome) {
    actor.source_in_flight = actor.source_in_flight.saturating_sub(1);
    actor.outcome(outcome);
    actor.remove_closed();
    publish(shared, actor);
}

fn publish(shared: &Shared, actor: &mut Actor) {
    let next_view = actor.view();
    let mut view = shared.view.lock_or_recover();
    if *view != next_view {
        *view = next_view;
        shared.view_version.fetch_add(1, Ordering::Release);
    }
    drop(view);
    for (pending, value) in actor.preparation_results.drain(..) {
        pending.complete(value);
    }
    for (result, value) in actor.activation_results.drain(..) {
        *result.lock_or_recover() = Some(value);
    }
}

#[cfg(test)]
pub(crate) mod tests;
