//! The Files plugin on the window plugin kernel.
//!
//! [`FilesTabs`] implements [`TabKind`], [`TabClose`] and [`TabPersistence`]
//! directly, and its state is an [`Rc<FilesState>`] created under
//! [`WindowInstall::owner`] instead of a store slot or a feature-handle table.
//! This is the crate's one window plugin entry; the worker half is built by
//! [`crate::plugin::build`] and installed through the runtime kernel.
//!
//! The plugin never receives the window. Everything it needs from the client
//! is one method on [`FilesHost`]; everything it needs from the Files runtime is
//! one method on [`FilesServices`], which [`FilesHandle`] implements.

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use nsh_core::element::reactive::Owner;
use nsh_core::prelude::*;
use octarium_api::{FileKey, WorkspaceKey};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::I18n;
use octarium_ui_plugin::compose::{Plugin, WindowInstall};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_syntax::service::SyntaxService;
use octarium_ui_window::{
    dock::{
        retained::RetainedContent,
        tiling::{LeafId, Projection},
    },
    placement::Placements,
    plugin::{
        Body, BodyCx, CloseCx, CommandCx, MenuCx, ObserveCx, ResourceId, RestoreCx, SaveCx,
        SavedTab, TabClose, TabCx, TabDrag, TabItem, TabKey, TabKind, TabParts, TabPersistence,
        WindowPlugin,
    },
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        tab::{PollResult, Preparation},
    },
};

use super::FilesPublication;

use crate::{
    browser::FilesIntent,
    editor::Editor,
    plugin::FilesHandle,
    runtime::FilesWorkspaceOwner,
    view::{
        editor::{DocumentKey, FileDock, FileTabLabel, file_tab_label},
        files::{FileTab, KIND_ID},
    },
};

/// The saved-layout schema of a Files tab payload.
pub const FILE_SCHEMA: u32 = 1;

/// One file tab's feature-owned payload.
///
/// The window moves it without reading it; [`FilesTabs`] downcasts it back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTabData {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
}

impl FileTabData {
    pub fn new(workspace: WorkspaceKey, file: WorkspaceFileId) -> Self {
        Self { workspace, file }
    }
}

/// The placement identity of one file tab.
///
/// A file is identified by workspace and path, so the key is the serialized
/// [`FileKey`] the rest of the client already uses for file resources.
/// One file tab item.
pub fn item(workspace: WorkspaceKey, file: WorkspaceFileId) -> TabItem {
    let data = FileTabData::new(workspace, file);
    TabItem::new(tab_key(&data.workspace, &data.file), data)
}

pub fn tab_key(workspace: &WorkspaceKey, file: &WorkspaceFileId) -> TabKey {
    let identity = FileKey {
        workspace: workspace.clone(),
        file: file.clone(),
    };
    TabKey::new(
        KIND_ID,
        serde_json::to_string(&identity).expect("file identity is serializable"),
    )
}

/// One file resource: the placement identity plus the live document
/// incarnation a close is captured against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileResource {
    pub workspace: WorkspaceKey,
    pub file: WorkspaceFileId,
    pub incarnation: u64,
}

impl FileResource {
    pub fn new(workspace: WorkspaceKey, file: WorkspaceFileId, incarnation: u64) -> Self {
        Self {
            workspace,
            file,
            incarnation,
        }
    }

    /// The window resource for this file document.
    pub fn id(&self) -> ResourceId {
        ResourceId::new(
            KIND_ID,
            serde_json::json!({
                "identity": FileKey {
                    workspace: self.workspace.clone(),
                    file: self.file.clone(),
                },
                "incarnation": self.incarnation,
            })
            .to_string(),
        )
    }

    /// Decode a resource this kind produced.
    pub fn from_id(resource: &ResourceId) -> Option<Self> {
        if resource.kind != KIND_ID {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&resource.key).ok()?;
        let identity: FileKey = serde_json::from_value(value.get("identity")?.clone()).ok()?;
        let incarnation = value.get("incarnation")?.as_u64()?;
        Some(Self::new(identity.workspace, identity.file, incarnation))
    }
}

/// Localized copy a Files tab renders with.
pub type Copy = ReadSignal<Rc<RefCell<I18n>>>;

/// The client services a Files plugin needs.
///
/// Each method is one question the plugin used to ask a global store or the
/// whole window. A client implements this for its window state; a test
/// implements the handful it exercises. Every method except [`Self::copy`] has
/// a benign default so a partial host stays honest instead of guessing.
pub trait FilesHost {
    /// Localized copy, owned by the window.
    fn copy(&self) -> Copy;

    /// The leaf these tabs act in.
    fn leaf(&self) -> LeafId {
        LeafId(0)
    }

    /// The workspace the window selected.
    fn selected_workspace(&self) -> Option<WorkspaceKey> {
        None
    }

    /// The selected workspace's lane is connected.
    fn connected(&self) -> bool {
        false
    }

    /// The observation request this frame runs for.
    fn request(&self) -> u64 {
        0
    }

    /// The syntax service, when the window has one.
    fn syntax(&self) -> Option<SyntaxService> {
        None
    }

    /// The current dock projection.
    fn projection(&self) -> Option<Memo<Projection>> {
        None
    }

    /// The window's placements.
    fn placements(&self) -> Option<Signal<Placements>> {
        None
    }

    /// Tabs the window remembers as closed, so a logical close can record one.
    fn closed_tabs(&self) -> Option<Signal<Vec<(WorkspaceKey, TabItem)>>> {
        None
    }

    /// Drop a leaf that a logical close left empty.
    fn collapse_empty_panes(&self) {}

    /// Whether the selected workspace's content is visible.
    fn workspace_visible(&self) -> Option<Memo<bool>> {
        None
    }

    /// Whether the editor header is visible.
    fn header_visible(&self) -> Option<Memo<bool>> {
        None
    }

    /// The file family font.
    fn family(&self) -> Option<Memo<String>> {
        None
    }

    /// Whether `leaf` holds the primary surface.
    fn primary_surface(&self, _leaf: LeafId) -> bool {
        false
    }

    /// The editor and its published scope for one workspace.
    fn active_editor(
        &self,
        _workspace: &WorkspaceKey,
    ) -> Option<(Editor, crate::browser::FilesScope)> {
        None
    }

    /// Register a native document's focus restore.
    fn register_focus(&self, _key: &DocumentKey, _focus: Rc<dyn Fn()>) {}

    /// Observe focus moving into a native document.
    fn observe_focus(&self, _key: &DocumentKey) {}

    /// Activate one leaf.
    fn activate(&self, _leaf: LeafId) {}

    /// Select one native document in a leaf.
    fn select_document(&self, _leaf: LeafId, _key: &DocumentKey) {}

    /// Whether navigation is blocked by window state.
    fn navigation_blocked(&self) -> bool {
        false
    }

    /// Whether `leaf` is locked against closing.
    fn leaf_close_locked(&self, _leaf: LeafId) -> bool {
        false
    }

    /// Whether one file can be placed in `leaf`.
    fn can_place_file(&self, _leaf: LeafId, _file: &WorkspaceFileId) -> bool {
        false
    }

    /// The leaf already holding one file, if any.
    fn existing_file_owner(
        &self,
        _workspace: &WorkspaceKey,
        _file: &WorkspaceFileId,
    ) -> Option<LeafId> {
        None
    }

    /// Publish a restored or navigated file placement.
    fn publish_file_placement(
        &self,
        _leaf: LeafId,
        _file: &WorkspaceFileId,
        _restoring: bool,
    ) -> bool {
        false
    }

    /// Select one file tab.
    fn select(&self, _workspace: &WorkspaceKey, _file: &WorkspaceFileId) {}

    /// Admit the native host a restored file tab needs.
    fn restore_host(&self, _workspace: &WorkspaceKey, _file: &WorkspaceFileId) {}

    /// Runs after a drop placed one file tab.
    fn after_drop(&self, _workspace: &WorkspaceKey, _file: &WorkspaceFileId) {}

    /// What closing one file means before the user is asked.
    fn close_requirement(&self, _file: &WorkspaceFileId) -> CloseKind {
        CloseKind::Direct
    }

    /// One structured row for a window or pane summary.
    fn close_summary(&self, _files: Option<&[WorkspaceFileId]>) -> Option<ClosePromptItem> {
        None
    }

    /// Re-check that one file's close is still the captured one.
    fn confirm_close(&self, _workspace: &WorkspaceKey, _file: &WorkspaceFileId) -> bool {
        false
    }

    /// Admit the backend close operation for one file.
    fn admit_close(
        &self,
        _id: u64,
        _workspace: &WorkspaceKey,
        _file: &WorkspaceFileId,
    ) -> Result<Option<CloseHandle>, String> {
        Ok(None)
    }
}

impl std::ops::Deref for FilesState {
    type Target = crate::window::FilesWindowState;

    fn deref(&self) -> &Self::Target {
        &self.window
    }
}

/// The Files runtime services the window plugin uses.
///
/// [`FilesHandle`] is generic over the workspace owner the runtime holds, but a
/// window plugin never names that owner, so this port erases it.
pub trait FilesServices: 'static {
    /// One workspace's retained editor.
    fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor>;
    /// Every retained editor, or `None` while the registry is busy.
    fn retained_editors(&self) -> Option<Vec<Editor>>;
    /// Submit one tree intent.
    fn submit(&self, intent: FilesIntent) -> Result<(), String>;
    /// Take the next publication the worker landed.
    fn try_take(&self) -> Option<octarium_ui_runtime::scope::Scoped<FilesPublication>>;
    /// The latest publication, without consuming it.
    fn snapshot(&self) -> octarium_ui_runtime::scope::Scoped<FilesPublication>;
}

impl<O: FilesWorkspaceOwner> FilesServices for FilesHandle<O> {
    fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        FilesHandle::editor(self, workspace)
    }

    fn retained_editors(&self) -> Option<Vec<Editor>> {
        FilesHandle::retained_editors(self)
    }

    fn submit(&self, intent: FilesIntent) -> Result<(), String> {
        FilesHandle::submit(self, intent)
    }

    fn try_take(&self) -> Option<octarium_ui_runtime::scope::Scoped<FilesPublication>> {
        FilesHandle::try_take(self)
    }

    fn snapshot(&self) -> octarium_ui_runtime::scope::Scoped<FilesPublication> {
        FilesHandle::snapshot(self)
    }
}

/// Files plugin state, owned by the window's reactive owner.
pub struct FilesState {
    host: Rc<dyn FilesHost>,
    services: Option<Rc<dyn FilesServices>>,
    /// Restored tabs the editor has not opened yet. Owned here now, not by the
    /// window's placements.
    unopened: Signal<HashSet<(WorkspaceKey, WorkspaceFileId)>>,
    /// Window-facing view state, moved out of the window store.
    window: crate::window::FilesWindowState,
    /// The latest worker publication, landed by [`FilesFrame`].
    publication: Signal<FilesPublication>,
}

impl FilesState {
    /// Create the state under `owner`, so it is released with the window.
    pub fn new(
        owner: &Owner,
        host: Rc<dyn FilesHost>,
        services: Option<Rc<dyn FilesServices>>,
    ) -> Self {
        owner.run(|| Self {
            host,
            services,
            unopened: signal(HashSet::new()),
            window: crate::window::FilesWindowState::new(*owner),
            publication: signal(FilesPublication::default()),
        })
    }

    /// The window-facing view state this plugin owns.
    pub fn window(&self) -> &crate::window::FilesWindowState {
        &self.window
    }

    /// The latest landed publication, tracked for a view that renders it.
    pub fn publication(&self) -> FilesPublication {
        self.publication.get()
    }

    /// Replace the landed publication for a client test.
    #[cfg(feature = "test-support")]
    pub fn set_publication_for_test(&self, publication: FilesPublication) {
        self.publication.set(publication);
    }

    /// Land one publication, keeping the editor diagnostic when the next one
    /// has none.
    fn land(&self, next: FilesPublication, preserve_error: bool) {
        let error = preserve_error
            .then(|| {
                self.publication
                    .with_untracked(|current| current.view.error.clone())
            })
            .flatten();
        self.publication.set(FilesPublication {
            view: octarium_ui_files_view_error(next.view, error),
            ..next
        });
    }

    pub fn host(&self) -> &Rc<dyn FilesHost> {
        &self.host
    }

    pub fn services(&self) -> Option<&Rc<dyn FilesServices>> {
        self.services.as_ref()
    }

    /// Whether a restored tab has not been opened by the editor yet.
    pub fn is_unopened(&self, workspace: &WorkspaceKey, file: &WorkspaceFileId) -> bool {
        self.unopened
            .with(|known| known.contains(&(workspace.clone(), file.clone())))
    }

    /// Remember one restored tab until the editor opens or closes it.
    pub fn mark_unopened(&self, workspace: WorkspaceKey, file: WorkspaceFileId) {
        self.unopened.update(|known| {
            known.insert((workspace, file));
        });
    }

    /// The editor opened or closed one previously restored tab.
    pub fn mark_opened(&self, workspace: &WorkspaceKey, file: &WorkspaceFileId) {
        self.unopened.update(|known| {
            known.remove(&(workspace.clone(), file.clone()));
        });
    }

    fn active_label(
        &self,
        workspace: &WorkspaceKey,
        file: &WorkspaceFileId,
    ) -> Option<FileTabLabel> {
        let (editor, _) = self.host.active_editor(workspace)?;
        let view = editor.view();
        (view.active.as_ref() == Some(file))
            .then(|| file_tab_label(&view))
            .flatten()
    }

    fn file_tab<'a>(&self, workspace: &WorkspaceKey, file: &'a WorkspaceFileId) -> FileTab<'a> {
        FileTab {
            file,
            label: self.active_label(workspace, file),
            connected: self.host.connected(),
            copy: Some(self.host.copy()),
        }
    }

    /// Build the native editor body. Props come from this state and the host,
    /// never from a window-wide `ViewState`.
    pub fn editor_body(&self, _cx: &BodyCx<'_>) -> AnyElement {
        let host = self.host.clone();
        let services = self.services.clone();
        let composing = self.window.composing;
        let line_jump = self.window.line_jump;
        let projection = host
            .projection()
            .unwrap_or_else(|| computed(Projection::default));
        let placements = host
            .placements()
            .unwrap_or_else(|| signal_with(Placements::default(), SignalEquals::Never));
        let workspace_visible = host
            .workspace_visible()
            .unwrap_or_else(|| computed(|| true));
        let header_visible = host.header_visible().unwrap_or_else(|| computed(|| true));
        let family = host.family().unwrap_or_else(|| computed(String::new));
        let dock = FileDock {
            editors: Rc::new(move || {
                services
                    .as_ref()
                    .and_then(|services| services.retained_editors())
            }),
            composing,
            line_jump,
            projection,
            placements,
            workspace_visible,
            header_visible,
            family,
            copy: host.copy(),
            syntax: host.syntax(),
            selected_workspace: {
                let host = host.clone();
                Rc::new(move || host.selected_workspace())
            },
            request: {
                let host = host.clone();
                Rc::new(move || host.request())
            },
            primary_surface: {
                let host = host.clone();
                Rc::new(move |leaf| host.primary_surface(leaf))
            },
            active_editor: {
                let host = host.clone();
                Rc::new(move |workspace| host.active_editor(workspace))
            },
            register_focus: {
                let host = host.clone();
                Rc::new(move |key, focus| host.register_focus(key, focus))
            },
            observe_focus: {
                let host = host.clone();
                Rc::new(move |key| host.observe_focus(key))
            },
            activate: {
                let host = host.clone();
                Rc::new(move |leaf| host.activate(leaf))
            },
            select: {
                let host = host.clone();
                Rc::new(move |leaf, key| host.select_document(leaf, key))
            },
        };
        RetainedContent::mount(dock)
    }
}

/// The Files tab plugin.
pub struct FilesTabs {
    state: Rc<FilesState>,
}

impl FilesTabs {
    pub fn new(state: Rc<FilesState>) -> Self {
        Self { state }
    }
}

impl TabKind for FilesTabs {
    fn id(&self) -> KindId {
        KIND_ID
    }

    fn presentation(&self, _cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts> {
        let data = item.payload::<FileTabData>()?;
        let legacy = self.state.file_tab(&data.workspace, &data.file).parts();
        Some(TabParts {
            title: legacy.title,
            close_title: legacy.close_title,
            accessibility: legacy.accessibility,
            dirty: legacy.dirty,
            decoration: legacy.decoration,
        })
    }

    fn body(&self) -> Body {
        let state = self.state.clone();
        Body::Native(Box::new(move |cx| state.editor_body(cx)))
    }

    fn menu(&self, _cx: &MenuCx<'_>) -> Vec<octarium_ui_window::plugin::MenuEntry> {
        Vec::new()
    }

    fn select(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let Some(data) = item.payload::<FileTabData>() else {
            return false;
        };
        self.state.host.select(&data.workspace, &data.file);
        self.state.mark_opened(&data.workspace, &data.file);
        let _ = cx;
        true
    }

    fn pre_close(&self, _cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let Some(data) = item.payload::<FileTabData>() else {
            return false;
        };
        let unopened = self.state.is_unopened(&data.workspace, &data.file);
        crate::window::close_unopened(self.state.window(), &*self.state.host, item, unopened)
    }

    fn restore_host(&self, cx: &CommandCx<'_>, item: &TabItem) {
        if let Some(data) = item.payload::<FileTabData>() {
            self.state.host.restore_host(&data.workspace, &data.file);
        }
        let _ = cx;
    }

    fn after_drop(&self, cx: &CommandCx<'_>, item: &TabItem) {
        if let Some(data) = item.payload::<FileTabData>() {
            self.state.host.after_drop(&data.workspace, &data.file);
        }
        let _ = cx;
    }

    fn local_close(&self, cx: &CommandCx<'_>, item: &TabItem) {
        if let Some(data) = item.payload::<FileTabData>() {
            self.state.mark_opened(&data.workspace, &data.file);
        }
        let _ = cx;
    }

    fn blocks_navigation(&self, _cx: &CommandCx<'_>) -> bool {
        self.state.host.navigation_blocked()
    }

    fn resource(&self, _cx: &CommandCx<'_>, item: &TabItem) -> Option<ResourceId> {
        let data = item.payload::<FileTabData>()?;
        let editor = self.state.host.active_editor(&data.workspace)?.0;
        let incarnation = editor
            .view()
            .documents
            .iter()
            .find(|document| document.file == data.file)
            .map_or(0, |document| document.incarnation);
        Some(FileResource::new(data.workspace.clone(), data.file.clone(), incarnation).id())
    }

    fn owns_resource(&self, item: &TabItem, resource: &ResourceId) -> bool {
        let Some(data) = item.payload::<FileTabData>() else {
            return false;
        };
        FileResource::from_id(resource)
            .is_some_and(|known| known.workspace == data.workspace && known.file == data.file)
    }

    fn logical(&self, resource: &ResourceId) -> Option<ResourceId> {
        let file = FileResource::from_id(resource)?;
        Some(ResourceId::new(
            resource.kind.clone(),
            serde_json::to_string(&(&file.workspace, &file.file)).ok()?,
        ))
    }
}

impl TabClose for FilesTabs {
    fn requires_backend(&self) -> bool {
        true
    }

    fn requirement(&self, _cx: &CloseCx<'_>, item: &TabItem) -> CloseKind {
        let Some(data) = item.payload::<FileTabData>() else {
            return CloseKind::Direct;
        };
        self.state.host.close_requirement(&data.file)
    }

    fn summary(&self, _cx: &CloseCx<'_>, items: &[TabItem]) -> Option<ClosePromptItem> {
        let files = items
            .iter()
            .map(|item| item.payload::<FileTabData>().map(|data| data.file.clone()))
            .collect::<Option<Vec<_>>>()?;
        self.state.host.close_summary(Some(&files))
    }

    fn admit(
        &self,
        _cx: &CloseCx<'_>,
        id: u64,
        workspace: &WorkspaceKey,
        resource: &octarium_ui_window::plugin::ResourceId,
    ) -> Result<Option<CloseHandle>, String> {
        let key = FileResource::from_id(resource)
            .ok_or_else(|| "File close identity is invalid".to_owned())?;
        if &key.workspace != workspace {
            return Err("File close identity belongs to another workspace".to_owned());
        }
        self.state.host.admit_close(id, workspace, &key.file)
    }

    fn confirms(
        &self,
        _cx: &CloseCx<'_>,
        resource: &octarium_ui_window::plugin::ResourceId,
    ) -> bool {
        let Some(key) = FileResource::from_id(resource) else {
            return false;
        };
        self.state.host.confirm_close(&key.workspace, &key.file)
    }

    fn unopened(&self, _cx: &CloseCx<'_>, item: &TabItem) -> bool {
        item.payload::<FileTabData>()
            .is_some_and(|data| self.state.is_unopened(&data.workspace, &data.file))
    }

    fn order(&self) -> CloseOrder {
        CloseOrder::Decision
    }
}

impl TabDrag for FilesTabs {
    fn identity(
        &self,
        _cx: &octarium_ui_window::plugin::DragCx<'_>,
        item: &TabItem,
    ) -> Option<ResourceId> {
        let data = item.payload::<FileTabData>()?;
        let (editor, _) = self.state.host.active_editor(&data.workspace)?;
        let view = editor.view();
        let incarnation = view
            .documents
            .iter()
            .find(|document| document.file == data.file)
            .map(|document| document.incarnation)?;
        Some(FileResource::new(data.workspace.clone(), data.file.clone(), incarnation).id())
    }

    fn authority(
        &self,
        _cx: &octarium_ui_window::plugin::DragCx<'_>,
        item: &TabItem,
    ) -> Option<octarium_ui_window::plugin::DragAuthority> {
        let data = item.payload::<FileTabData>()?;
        let (editor, _) = self.state.host.active_editor(&data.workspace)?;
        let authority = crate::editor::DragAuthority::capture(editor)?;
        Some(octarium_ui_window::plugin::DragAuthority::new(authority))
    }

    fn prepare(
        &self,
        _cx: &octarium_ui_window::plugin::DragCx<'_>,
        _target: LeafId,
        _edge: Option<octarium_ui_window::dock::tiling::Edge>,
        _index: Option<usize>,
        capture: &octarium_ui_window::drag::DragCapture,
    ) -> Preparation {
        let Some(file) = capture
            .item
            .as_ref()
            .and_then(|item| item.payload::<FileTabData>())
            .map(|data| &data.file)
        else {
            return Preparation::Ready;
        };
        let Some(incarnation) = capture
            .resource()
            .and_then(|resource| FileResource::from_id(&resource.resource))
            .map(|resource| resource.incarnation)
        else {
            return Preparation::Refused;
        };
        let Some(authority) = capture.authority_as::<crate::editor::DragAuthority>() else {
            return Preparation::Refused;
        };
        let ticket = match authority.prepare(file, incarnation) {
            Ok(Some(ticket)) => ticket,
            Ok(None) => return Preparation::Ready,
            Err(_) => return Preparation::Refused,
        };
        self.state.window().activating.set(true);
        Preparation::Waiting(Box::new(ticket))
    }

    fn poll(
        &self,
        _cx: &octarium_ui_window::plugin::DragCx<'_>,
        pending: &octarium_ui_window::plugin::DragPending<'_>,
        capture: &octarium_ui_window::drag::DragCapture,
    ) -> PollResult {
        let outcome = self.poll_activation(pending, capture);
        if !matches!(outcome, PollResult::Waiting) {
            self.state.window().activating.set(false);
        }
        outcome
    }

    fn authority_current(
        &self,
        cx: &octarium_ui_window::plugin::DragCx<'_>,
        authority: &octarium_ui_window::plugin::DragAuthority,
    ) -> bool {
        let Some(authority) = authority.downcast::<crate::editor::DragAuthority>() else {
            return true;
        };
        let Some((editor, observed)) = self.state.host.active_editor(cx.workspace) else {
            return false;
        };
        authority.remains_current(Some(&editor), Some(&observed))
    }
}

impl FilesTabs {
    fn poll_activation(
        &self,
        pending: &octarium_ui_window::plugin::DragPending<'_>,
        capture: &octarium_ui_window::drag::DragCapture,
    ) -> PollResult {
        let Some(ticket) = pending.downcast::<crate::editor::ActivationTicket>() else {
            return PollResult::Failed("File activation state mismatch".into());
        };
        let Some(result) = ticket.result() else {
            return PollResult::Waiting;
        };
        if let Err(error) = result {
            return PollResult::Failed(error);
        }
        let Some(file) = capture
            .item
            .as_ref()
            .and_then(|item| item.payload::<FileTabData>())
            .map(|data| &data.file)
        else {
            return PollResult::Cancelled;
        };
        if capture
            .authority_as::<crate::editor::DragAuthority>()
            .is_some_and(|authority| authority.is_active(file))
        {
            PollResult::Ready
        } else {
            PollResult::Cancelled
        }
    }
}

impl TabPersistence for FilesTabs {
    fn save(&self, _cx: &SaveCx<'_>, item: &TabItem) -> Option<SavedTab> {
        let data = item.payload::<FileTabData>()?;
        Some(SavedTab::new(
            KIND_ID,
            FILE_SCHEMA,
            serde_json::json!({
                "workspace": data.workspace,
                "file": data.file,
            }),
        ))
    }

    fn restore(&self, cx: &RestoreCx<'_>, saved: SavedTab) -> Option<TabItem> {
        if saved.kind != KIND_ID || saved.schema != FILE_SCHEMA {
            return None;
        }
        let workspace: WorkspaceKey =
            serde_json::from_value(saved.payload.get("workspace")?.clone()).ok()?;
        let file: WorkspaceFileId =
            serde_json::from_value(saved.payload.get("file")?.clone()).ok()?;
        let data = FileTabData::new(workspace, file);
        if &data.workspace != cx.workspace {
            return None;
        }
        self.state
            .mark_unopened(data.workspace.clone(), data.file.clone());
        Some(TabItem::new(tab_key(&data.workspace, &data.file), data))
    }

    fn observed(
        &self,
        _cx: &ObserveCx<'_>,
        _workspace: &WorkspaceKey,
    ) -> Vec<octarium_ui_window::plugin::Observed> {
        Vec::new()
    }
}

/// The Files window plugin descriptor.
///
/// The client supplies the window-owned services through [`FilesHost`] and the
/// runtime handle through [`FilesHandle`].
pub fn plugin<O: FilesWorkspaceOwner>(
    host: Rc<dyn FilesHost>,
    handle: Option<FilesHandle<O>>,
) -> Plugin {
    let services: Option<Rc<dyn FilesServices>> =
        handle.map(|handle| Rc::new(handle) as Rc<dyn FilesServices>);
    Plugin::new(manifest()).window(Box::new(move |install: &WindowInstall<'_>| {
        let state = Rc::new(FilesState::new(
            install.owner,
            host.clone(),
            services.clone(),
        ));
        let answer = state.clone();
        install
            .bus
            .request::<FilesStateRequest, Rc<FilesState>>(Rc::new(move |_| answer.clone()));
        let frame = state.clone();
        Ok(WindowPlugin::new()
            .tab(FilesTabs::new(state))
            .frame(FilesFrame::new(frame)))
    }))
}

/// Keep the current diagnostic when a publication carries none.
fn octarium_ui_files_view_error(
    mut view: crate::browser::FilesView,
    error: Option<String>,
) -> crate::browser::FilesView {
    if view.error.is_none() {
        view.error = error;
    }
    view
}

/// The Files frame observer: lands worker publications in the plugin state.
pub struct FilesFrame {
    state: Rc<FilesState>,
}

impl FilesFrame {
    pub(crate) fn new(state: Rc<FilesState>) -> Self {
        Self { state }
    }
}

impl octarium_ui_window::plugin::FrameObserver for FilesFrame {
    fn frame(
        &self,
        cx: &octarium_ui_window::plugin::FrameCx<'_>,
        phase: octarium_ui_window::plugin::FramePhase,
    ) -> octarium_ui_window::plugin::FrameOutcome {
        use octarium_ui_window::plugin::{FrameOutcome, FramePhase};

        let Some(services) = &self.state.services else {
            return FrameOutcome::IDLE;
        };
        match phase {
            FramePhase::Snapshot => {
                let _ = services.try_take();
                self.state.land(services.snapshot().value, true);
                FrameOutcome::IDLE
            }
            FramePhase::Poll if !cx.host.accepted_snapshot => match services.try_take() {
                Some(scoped)
                    if scoped.scope.request == 0 || scoped.scope.request == cx.host.request =>
                {
                    self.state.land(scoped.value, false);
                    FrameOutcome::PUBLISHED
                }
                Some(_) | None => FrameOutcome::IDLE,
            },
            _ => FrameOutcome::IDLE,
        }
    }
}

/// Ask the Files plugin for its window state.
#[derive(Clone, Copy, Debug)]
pub struct FilesStateRequest;

/// The manifest this plugin declares.
pub fn manifest() -> octarium_ui_plugin_wire::PluginManifest {
    octarium_ui_plugin_wire::PluginManifest::builtin("octarium.files", [KIND_ID])
}

#[cfg(test)]
mod tests;
