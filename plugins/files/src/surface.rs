//! The File editor panel and Files drawer as a surface plugin.
//!
//! The plugin owns its shared scope, tree projection, and retained editors
//! registry through its registered worker.

use std::{cell::RefCell, path::Path, rc::Rc, sync::Arc, time::Duration};

use morino_ui_kit::{
    design::{FeedbackLevel, dimension::FILE_TREE_ICON},
    file_links::{FileOpenHost, FileTarget},
};
use morino_ui_surface::{
    frame::{
        close::{CloseJob, CloseKind, ClosePromptItem},
        navigation_blocked,
    },
    plugin::{
        ClientPreferencesService, DrawerSpec, DrawerWidthRange, FailureDisposition, GuardKind,
        GuardLease, GuardSnapshot, HostBridge, HostCommand, MorinoPlugin, MountMode,
        PanelDescriptor, PanelInstance, PanelProvider, PlacementHint, PluginRegistry, RequestKind,
        ResourceKey, SurfaceSlot, TabInlineEditor, TabMenuEntry, TabPresentation,
        fixed_width_policy,
    },
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    plugin::identity,
    runtime::{FileTreePreferencesStore, FileViewStateStore},
    view::{
        FileCopy, FilesFeedback, FilesLinkState, FilesModel, FilesReconnect,
        editor::{DocumentKey, DocumentLineJump, FileHeaderState, single_file_body},
        files::{CloseSnapshot, Create, Open, Submit, files_panel, register_image_loader},
    },
};
mod worker;

use morino_api::WorkspaceKey;
use morino_domain::workspace::{SyncedTabKey, WorkspaceFileId};
use morino_plugin_sdk::i18n::message::{MessageId, UiText};
use morino_ui_syntax::service::SyntaxService;
use morino_ui_text::markdown::ImageSourceHost;
use nsh_core::prelude::{
    AnyElement, IntoElement, Memo, ParentElement, Prop, SharedString, Styled, computed, effect,
    provide_context, px, signal, spawn, view,
};
use worker::{FilesBinding, SharedState, shared_state, start_create};

/// The editor panel kind.
pub const FILE_KIND: &str = "file";

/// The Files drawer kind.
pub const FILES_DRAWER_KIND: &str = "morino.files";

/// File-tree disclosure preferences registered in `FrameServices` by the host.
#[derive(Clone)]
pub struct FileTreePreferencesService(pub Arc<dyn FileTreePreferencesStore>);

/// Per-file viewer presentation registered in `FrameServices` by the host.
#[derive(Clone)]
pub struct FileViewerStateService(pub Arc<dyn FileViewStateStore>);

/// Installs the File editor panel and Files drawer.
#[derive(Default)]
pub struct FilesPlugin {
    state: SharedState,
}

impl FilesPlugin {
    pub fn new() -> Self {
        crate::i18n::register();
        Self::default()
    }

    #[cfg(test)]
    pub(super) fn install_link_services(&self, host: HostBridge) {
        install_link_services(&self.state, host);
    }
}

/// Expose workspace media loading and file link opening via Surface services.
fn install_link_services(state: &SharedState, host: HostBridge) {
    let services = host.services().clone();
    let connected = host.snapshot.connected;
    let active_workspace = host.snapshot.workspace_id;
    let observe_slot = state.clone();
    let scope_slot = state.clone();
    let requests_slot = state.clone();
    let scope_fn = Rc::new(move || {
        let workspace = scope_slot
            .get()
            .and_then(|binding| binding.scope.get_untracked().workspace)
            .or_else(|| {
                active_workspace
                    .get_untracked()
                    .and_then(|id| serde_json::from_str::<WorkspaceKey>(&id).ok())
            });
        workspace
            .map(|ws| format!("{}:{}", ws.backend.as_str(), ws.workspace.as_str()).into())
            .unwrap_or_default()
    });
    let image_host = ImageSourceHost::with_dynamic_scope(
        "",
        scope_fn,
        register_image_loader(
            true,
            move || {
                if !connected.get_untracked() {
                    return None;
                }
                let binding = observe_slot.get()?;
                let scope = binding.scope.get_untracked();
                let workspace = scope.workspace?;
                scope.service?;
                let root = binding.view.get_untracked().workspace_root;
                Some((workspace, root))
            },
            move |workspace| requests_slot.get()?.image_requests(workspace),
        ),
    );
    services.register(Rc::new(image_host));

    let open_slot = state.clone();
    let open_host = host;
    let file_host = FileOpenHost {
        label: SharedString::from("files"),
        anchor: None,
        base: None,
        open: Rc::new(move |target| open_file_link(&open_slot, &open_host, target)),
    };
    services.register(Rc::new(file_host));
}

fn resolve_link_file_id(
    target: &FileTarget,
    workspace_root: Option<&Path>,
) -> Option<WorkspaceFileId> {
    let target_text = target.path.to_str()?;
    let root_text = workspace_root.and_then(|root| root.to_str());
    let raw = if morino_paths::remote::is_remote_absolute(target_text) {
        target_text.to_owned()
    } else {
        morino_paths::remote::remote_join(root_text?, target_text)
    };
    let normalized = morino_paths::remote::remote_normalize(&raw)?;
    if let Some(root) = root_text
        && let Some(relative) = morino_paths::remote::remote_strip_prefix(&normalized, root)
        && !relative.is_empty()
        && let Ok(file) = WorkspaceFileId::new(relative)
    {
        return Some(file);
    }
    WorkspaceFileId::from_absolute_path(normalized).ok()
}

fn open_file_link(state: &SharedState, host: &HostBridge, target: &FileTarget) -> bool {
    let toast = |message: UiText| {
        host.dispatch(HostCommand::ShowToast {
            message,
            level: FeedbackLevel::Error,
        });
    };
    if navigation_blocked(host.guards()) {
        toast(UiText::from_ref(
            crate::i18n::FilesMessage::ShellFinishComposing,
        ));
        return true;
    }
    let Some(binding) = state.get() else {
        toast(UiText::from_ref(
            crate::i18n::FilesMessage::ShellFilesUnavailable,
        ));
        return true;
    };
    if !host.snapshot.connected.get_untracked() {
        host.dispatch(HostCommand::RequestReconnect);
        if !host.snapshot.link_phase.get_untracked().is_recovering() {
            toast(UiText::from_ref(
                crate::i18n::FilesMessage::ShellFilesUnavailable,
            ));
        }
        return true;
    }
    let scope = binding.scope.get_untracked();
    let view = binding.view.get_untracked();
    let Some(files_scope) = view.scope.clone() else {
        toast(UiText::from_ref(
            crate::i18n::FilesMessage::ShellFilesUnavailable,
        ));
        return true;
    };
    if scope.service.is_none() || scope.workspace.as_ref() != Some(&files_scope.workspace) {
        if scope.service.is_none() {
            host.dispatch(HostCommand::RequestReconnect);
            if host.snapshot.link_phase.get_untracked().is_recovering() {
                return true;
            }
        }
        toast(UiText::from_ref(
            crate::i18n::FilesMessage::ShellFilesUnavailable,
        ));
        return true;
    }
    let Some(file) = resolve_link_file_id(target, view.workspace_root.as_deref()) else {
        toast(UiText::from_ref(
            crate::i18n::FilesMessage::ShellFilesUnavailable,
        ));
        return true;
    };
    let Some(editor) = binding.editor(&files_scope.workspace) else {
        toast(UiText::from_ref(
            crate::i18n::FilesMessage::ShellFilesUnavailable,
        ));
        return true;
    };
    if let Err(err) = editor.open(files_scope.clone(), file.clone()) {
        let phase = host.snapshot.link_phase.get_untracked();
        match morino_ui_surface::plugin::evaluate_error_text(
            RequestKind::InteractiveRead,
            &err,
            phase,
        ) {
            FailureDisposition::Silent => {}
            FailureDisposition::WakeSilently => {
                host.dispatch(HostCommand::RequestReconnect);
            }
            FailureDisposition::WakeAndNotify(text) => {
                host.dispatch(HostCommand::RequestReconnect);
                toast(text);
            }
            FailureDisposition::Notify(text) => {
                toast(text);
            }
        }
        return true;
    }
    binding.line_jump.set(None);
    if let Some(line) = target.line {
        if let Some(doc) = editor.view().documents.iter().find(|doc| doc.file == file) {
            binding.line_jump.set(Some(DocumentLineJump {
                key: DocumentKey::of(doc),
                editor,
                scope: files_scope.clone(),
                line,
            }));
        } else {
            let line_jump = binding.line_jump;
            let scope_signal = binding.scope;
            let expected_file = file.clone();
            let jump_scope = files_scope.clone();
            spawn(async move {
                for _ in 0..200 {
                    if scope_signal.try_get().is_none_or(|current| {
                        current.workspace.as_ref() != Some(&jump_scope.workspace)
                    }) {
                        return;
                    }
                    let doc_view = editor.view();
                    if let Some(doc) = doc_view
                        .documents
                        .iter()
                        .find(|doc| doc.file == expected_file)
                    {
                        let _ = line_jump.try_set(Some(DocumentLineJump {
                            key: DocumentKey::of(doc),
                            editor,
                            scope: jump_scope,
                            line,
                        }));
                        return;
                    }
                    nsh_core::element::timer(Duration::from_millis(16)).await;
                }
            });
        }
    }
    host.dispatch(HostCommand::OpenPanel {
        slot: SurfaceSlot::Tiling,
        resource: identity::tab_key(&files_scope.workspace, &file),
        placement: PlacementHint::NewStage,
    });
    true
}

impl MorinoPlugin for FilesPlugin {
    fn id(&self) -> &'static str {
        FILE_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        registry
            .register_provider(Rc::new(FileProvider {
                state: self.state.clone(),
            }))
            .expect("the file kind is registered once");
        registry
            .register_provider(Rc::new(FilesDrawerProvider {
                state: self.state.clone(),
            }))
            .expect("the files drawer kind is registered once");
        let link_state = self.state.clone();
        registry.on_frame_ready(move |host| install_link_services(&link_state, host));
    }
}

#[derive(Deserialize)]
struct FileResourcePayload {
    #[serde(default)]
    workspace: Option<WorkspaceKey>,
    #[serde(default)]
    file: Option<WorkspaceFileId>,
    #[serde(default)]
    identity: Option<FileIdentityPayload>,
}

#[derive(Deserialize)]
struct FileIdentityPayload {
    workspace: WorkspaceKey,
    file: WorkspaceFileId,
}

fn parse_file_resource(
    resource: &ResourceKey,
    fallback_workspace: Option<WorkspaceKey>,
) -> (Option<WorkspaceKey>, Option<WorkspaceFileId>, String) {
    if let Ok(payload) = serde_json::from_str::<FileResourcePayload>(&resource.key) {
        let (workspace, file) = if let Some(identity) = payload.identity {
            (Some(identity.workspace), Some(identity.file))
        } else {
            (payload.workspace.or(fallback_workspace), payload.file)
        };
        let name = file
            .as_ref()
            .and_then(|file| {
                file.as_path()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| resource.key.clone());
        return (workspace, file, name);
    }
    let file = WorkspaceFileId::new(&resource.key).ok();
    let name = resource
        .key
        .rsplit('/')
        .next()
        .unwrap_or(&resource.key)
        .to_owned();
    (fallback_workspace, file, name)
}

struct FileProvider {
    state: SharedState,
}

impl PanelProvider for FileProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(FILE_KIND, SurfaceSlot::Tiling, MountMode::RetainedLayer)
            .persisted(true)
            .requires_backend(true)
            .close_order_weight(30)
            .listed_in_sidebar(true)
            .with_icon("files")
    }

    fn merge_key(&self, resource: &ResourceKey) -> Option<String> {
        Some(resource.key.clone())
    }

    fn persisted_title(&self, resource: &ResourceKey, _label: Option<&str>) -> Option<String> {
        let (_, _, name) = parse_file_resource(resource, None);
        (!name.trim().is_empty()).then_some(name)
    }

    fn accepts_persisted(
        &self,
        resource: &ResourceKey,
        workspace_scope: Option<&str>,
        _label: Option<&str>,
    ) -> bool {
        let (workspace, file, _) = parse_file_resource(resource, None);
        if file.is_none() {
            return false;
        }
        if let (Some(workspace), Some(scope_raw)) = (workspace, workspace_scope)
            && let Ok(target_ws) = serde_json::from_str::<WorkspaceKey>(scope_raw)
        {
            return workspace == target_ws;
        }
        true
    }

    fn resource_for_synced_tab(
        &self,
        workspace: &WorkspaceKey,
        key: &SyncedTabKey,
    ) -> Option<ResourceKey> {
        let SyncedTabKey::File { file } = key else {
            return None;
        };
        Some(identity::tab_key(workspace, file))
    }

    fn synced_tab_for_resource(
        &self,
        workspace: &WorkspaceKey,
        resource: &ResourceKey,
    ) -> Option<SyncedTabKey> {
        let (ws, file, _) = parse_file_resource(resource, None);
        (ws.as_ref() == Some(workspace))
            .then_some(file?)
            .map(|file| SyncedTabKey::File { file })
    }

    fn close_summary(&self, targets: &[&dyn PanelInstance]) -> Option<ClosePromptItem> {
        let documents = targets
            .iter()
            .map(|panel| !matches!(panel.close_kind(), CloseKind::Direct))
            .collect();
        crate::view::files::close_summary(&CloseSnapshot { documents })
    }

    fn mount_shell_overlay(&self, host: HostBridge) -> Option<AnyElement> {
        let state = shared_state(&self.state);
        let feedback_host = host.clone();
        provide_context(FilesFeedback(Rc::new(move |message, level| {
            feedback_host.dispatch(HostCommand::ShowToast { message, level });
        })));
        let reconnect_host = host.clone();
        provide_context(FilesLinkState(host.snapshot.link_phase));
        provide_context(FilesReconnect(Rc::new(move || {
            reconnect_host.dispatch(HostCommand::RequestReconnect);
        })));
        let mutations = state.mutations.active();

        let modal_guard = Rc::new(RefCell::new(None::<GuardLease>));
        let modal_host = host.clone();
        effect(move || {
            let active = mutations.with(|mutation| {
                matches!(
                    mutation.as_ref(),
                    Some(crate::view::files::form::FileMutation::Delete { .. })
                )
            });
            if active {
                if modal_guard.borrow().is_none() {
                    *modal_guard.borrow_mut() =
                        Some(modal_host.acquire_guard(GuardKind::ModalConfirm));
                }
            } else {
                modal_guard.borrow_mut().take();
            }
        });

        let nav_state = state.clone();
        let nav_host = host.clone();
        let last_active = RefCell::new(None::<Option<ResourceKey>>);
        effect(move || {
            let active = nav_host.snapshot.active_resource.get();
            let target = mutations.with(|mutation| match mutation.as_ref() {
                Some(crate::view::files::form::FileMutation::Rename {
                    target,
                    tab_guard: Some(_),
                    pending,
                    composing,
                    ..
                }) if !pending.get_untracked() && !composing.get_untracked() => {
                    Some(identity::tab_key(&target.scope.workspace, &target.file))
                }
                _ => None,
            });
            if target.is_none() {
                *last_active.borrow_mut() = None;
                return;
            }
            let mut prev = last_active.borrow_mut();
            let changed = prev.as_ref().is_some_and(|before| *before != active);
            *prev = Some(active.clone());
            drop(prev);
            if changed
                && let Some(target_res) = target
                && active.as_ref() != Some(&target_res)
            {
                nav_state.mutations.dismiss();
            }
        });

        let ime_guard = Rc::new(RefCell::new(None::<GuardLease>));
        let ime_host = host.clone();
        effect(move || {
            let composing = mutations.with(|mutation| {
                matches!(
                    mutation.as_ref(),
                    Some(crate::view::files::form::FileMutation::Rename {
                        tab_guard: Some(_),
                        composing,
                        ..
                    }) if composing.get()
                )
            });
            if composing {
                if ime_guard.borrow().is_none() {
                    *ime_guard.borrow_mut() =
                        Some(ime_host.acquire_guard(GuardKind::ImeComposition));
                }
            } else {
                ime_guard.borrow_mut().take();
            }
        });

        Some(state.mutation_dialogs(host.snapshot.locale))
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let state = shared_state(&self.state);
        let fallback_workspace = host
            .snapshot
            .workspace_id
            .get_untracked()
            .and_then(|id| serde_json::from_str::<WorkspaceKey>(&id).ok());
        let (workspace, file, name) = parse_file_resource(&resource, fallback_workspace);

        let composing = signal(false);
        let lease = Rc::new(RefCell::new(None::<GuardLease>));
        let guard_owner = host.clone();
        let guard_slot = lease.clone();
        effect(move || {
            if composing.get() {
                if guard_slot.borrow().is_none() {
                    *guard_slot.borrow_mut() =
                        Some(guard_owner.acquire_guard(GuardKind::ImeComposition));
                }
            } else {
                guard_slot.borrow_mut().take();
            }
        });

        let dirty = {
            let state = state.clone();
            let workspace = workspace.clone();
            let file = file.clone();
            computed(move || state.is_dirty(workspace.as_ref(), file.as_ref()))
        };
        let tab_name = name.clone();
        let title = computed(move || {
            if dirty.get() {
                format!("{tab_name} •")
            } else {
                tab_name.clone()
            }
        });

        let inline_editor = match (&workspace, &file) {
            (Some(workspace), Some(file)) => {
                Some(state.tab_inline_rename(workspace.clone(), file.clone(), host.snapshot.locale))
            }
            _ => None,
        };
        let header = FileHeaderState::new(composing, host.snapshot.locale);
        Box::new(FileInstance {
            state,
            host,
            workspace,
            file,
            name,
            composing,
            header,
            title,
            dirty,
            inline_editor,
            _guard: lease,
        })
    }
}

struct FileInstance {
    state: Rc<FilesBinding>,
    host: HostBridge,
    workspace: Option<WorkspaceKey>,
    file: Option<WorkspaceFileId>,
    name: String,
    composing: nsh_core::prelude::Signal<bool>,
    header: FileHeaderState,
    title: Memo<String>,
    dirty: Memo<bool>,
    inline_editor: Option<TabInlineEditor>,
    _guard: Rc<RefCell<Option<GuardLease>>>,
}

impl PanelInstance for FileInstance {
    fn mount(&self) -> AnyElement {
        let state = self.state.clone();
        let workspace = self.workspace.clone();
        let current = Rc::new(move || {
            let workspace = workspace.as_ref()?;
            state.editor(workspace)
        });
        let syntax = self
            .host
            .service::<SyntaxService>()
            .map(|service| (*service).clone());
        if let Some(image_host) = self.host.service::<ImageSourceHost>() {
            provide_context((*image_host).clone());
        }
        if let Some(file_host) = self.host.service::<FileOpenHost>() {
            provide_context((*file_host).clone());
        }
        if let Some(view_state) = self.host.service::<FileViewerStateService>() {
            provide_context((*view_state).clone());
        }
        let reconnect_host = self.host.clone();
        provide_context(FilesLinkState(self.host.snapshot.link_phase));
        provide_context(FilesReconnect(Rc::new(move || {
            reconnect_host.dispatch(HostCommand::RequestReconnect);
        })));
        if let Some(prefs) = self.host.service::<ClientPreferencesService>() {
            provide_context(crate::view::editor::EditorFontFamily(
                prefs.editor_font_family,
            ));
        }
        let body = single_file_body(
            (self.workspace.clone(), self.file.clone()),
            current,
            syntax,
            self.host.snapshot.visible,
            self.host.snapshot.focused,
            self.composing,
            self.state.line_jump,
            self.host.snapshot.locale,
            Some(self.header.clone()),
        );
        if let Some(prefs) = self.host.service::<ClientPreferencesService>() {
            let family = prefs.editor_font_family;
            return view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .font_family(move || family.get())
                .child(body)
                .into_element();
        }
        body.into_element()
    }

    fn header_badge(&self) -> Option<AnyElement> {
        Some(self.header.view())
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let name = self.name.clone();
        Some(TabPresentation {
            title: self.title,
            close_title: self.title,
            accessibility: self.title,
            dirty: self.dirty,
            decoration: Rc::new(move || {
                let name = name.clone();
                nsh_core::element::svg(move || crate::view::files::file_source(&name))
                    .size(px(FILE_TREE_ICON))
                    .flex_none()
                    .into_element()
            }),
        })
    }

    fn tab_menu_entries(&self) -> Vec<TabMenuEntry> {
        let (Some(workspace), Some(file)) = (self.workspace.clone(), self.file.clone()) else {
            return Vec::new();
        };
        let disabled_state = self.state.clone();
        let disabled_host = self.host.clone();
        let disabled_workspace = workspace.clone();
        let guards = self.host.guards().snapshot();
        let select_state = self.state.clone();
        let select_host = self.host.clone();
        let copy_rel_file = file.clone();
        let copy_abs_state = self.state.clone();
        let copy_abs_file = file.clone();
        let copy_abs_disabled_state = self.state.clone();
        vec![
            TabMenuEntry {
                id: "rename",
                icon: "pencil",
                label: UiText::message(MessageId::NavigatorRenameOpen),
                disabled: Rc::new(move || {
                    let scope = disabled_state.scope.get();
                    let view_scope = disabled_state.view.get().scope;
                    let guard_snapshot = guards.get();
                    let blocked = guard_snapshot.is_active(GuardKind::NavigationBlock)
                        || guard_snapshot.is_active(GuardKind::ModalConfirm)
                        || guard_snapshot.is_active(GuardKind::ImeComposition);
                    !disabled_host.snapshot.connected.get()
                        || blocked
                        || disabled_state.mutations.active().with(|m| {
                            m.as_ref()
                                .is_some_and(crate::view::files::form::FileMutation::is_pending)
                        })
                        || scope.service.is_none()
                        || scope.workspace.as_ref() != Some(&disabled_workspace)
                        || view_scope.as_ref().is_none_or(|view_scope| {
                            view_scope.workspace != disabled_workspace
                                || view_scope.request
                                    != disabled_host.snapshot.connection_epoch.get()
                        })
                }),
                on_select: Rc::new(move |trigger| {
                    let guards = select_host.guards();
                    let blocked = !select_host.snapshot.connected.get_untracked()
                        || guards.is_active(GuardKind::ImeComposition)
                        || guards.is_active(GuardKind::NavigationBlock)
                        || guards.is_active(GuardKind::ModalConfirm);
                    let Some(scope) = select_state
                        .view
                        .with_untracked(|v| v.scope.clone())
                        .filter(|s| {
                            s.workspace == workspace
                                && s.request
                                    == select_host.snapshot.connection_epoch.get_untracked()
                        })
                    else {
                        select_host.dispatch(HostCommand::ShowToast {
                            message: crate::view::files::ResourceError::Stale.message(),
                            level: FeedbackLevel::Warning,
                        });
                        return;
                    };
                    let guard_state = select_state.clone();
                    let guard_host = select_host.clone();
                    let guard_scope = scope.clone();
                    let guard = Rc::new(move || {
                        let current_scope = guard_state.scope.get_untracked();
                        let current_view = guard_state.view.with_untracked(|v| v.scope.clone());
                        guard_host.snapshot.connected.get_untracked()
                            && current_scope.service.is_some()
                            && current_scope.workspace.as_ref() == Some(&guard_scope.workspace)
                            && current_view.as_ref() == Some(&guard_scope)
                    });
                    if let Err(message) = select_state.open_mutation(
                        crate::view::files::form::MutationStart::RenameTab {
                            scope,
                            file: file.clone(),
                            guard,
                        },
                        trigger,
                        blocked,
                    ) {
                        select_host.dispatch(HostCommand::ShowToast {
                            message,
                            level: FeedbackLevel::Warning,
                        });
                    }
                }),
            },
            TabMenuEntry {
                id: "copy-absolute-path",
                icon: "copy",
                label: UiText::from_ref(crate::i18n::FilesMessage::FileCopyAbsolutePath),
                disabled: Rc::new(move || {
                    copy_abs_disabled_state
                        .view
                        .with(|v| v.workspace_root.is_none())
                }),
                on_select: Rc::new(move |_| {
                    let Some(root) = copy_abs_state
                        .view
                        .with_untracked(|v| v.workspace_root.clone())
                    else {
                        return;
                    };
                    let Some(root_text) = root.to_str() else {
                        return;
                    };
                    let relative = copy_abs_file.to_string();
                    let sep = morino_paths::remote::separator_for(root_text);
                    let joined = if root_text.ends_with('/') || root_text.ends_with('\\') {
                        format!("{root_text}{relative}")
                    } else {
                        format!("{root_text}{sep}{relative}")
                    };
                    drop(nsh_core::element::set_clipboard_text(joined));
                }),
            },
            TabMenuEntry {
                id: "copy-relative-path",
                icon: "copy",
                label: UiText::from_ref(crate::i18n::FilesMessage::FileCopyRelativePath),
                disabled: Rc::new(|| false),
                on_select: Rc::new(move |_| {
                    drop(nsh_core::element::set_clipboard_text(
                        copy_rel_file.to_string(),
                    ));
                }),
            },
        ]
    }

    fn tab_inline_editor(&self) -> Option<TabInlineEditor> {
        self.inline_editor.as_ref().map(|editor| TabInlineEditor {
            active: editor.active,
            mount: Rc::clone(&editor.mount),
        })
    }

    fn close_kind(&self) -> CloseKind {
        if !self.dirty.get_untracked() {
            return CloseKind::Direct;
        }
        let connected = self.host.snapshot.connected.get_untracked();
        let prompt = crate::view::files::file_close_prompt(&self.name, connected);
        if connected {
            CloseKind::Decide(prompt)
        } else {
            CloseKind::Confirm(prompt)
        }
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        let (Some(workspace), Some(file)) = (&self.workspace, &self.file) else {
            return Ok(None);
        };
        let Some(editor) = self.state.editor(workspace) else {
            return Ok(None);
        };
        let view = editor.view();
        let Some(incarnation) = view
            .documents
            .iter()
            .find(|document| &document.file == file)
            .map(|document| document.incarnation)
        else {
            return Ok(None);
        };
        crate::editor::register_close(editor, file.clone(), incarnation).map(Some)
    }

    fn handle_action(&self, action: &str, _payload: &Value) {
        if action == "save" {
            self.header.request_save();
        } else if action == "refresh"
            && let (Some(workspace), Some(file)) = (&self.workspace, &self.file)
            && let Some(editor) = self.state.editor(workspace)
        {
            let view = editor.view();
            if let (Some(scope), Some(doc)) = (
                view.scope,
                view.documents.into_iter().find(|d| &d.file == file),
            ) {
                let _ = editor.submit(crate::editor::EditorIntent {
                    scope,
                    file: file.clone(),
                    incarnation: doc.incarnation,
                    action: crate::editor::EditorAction::CheckDisk,
                });
            }
        }
    }
}

/// The files panel's model, rebuilt from the plugin state inside a binding.
fn read_files_model(
    state: &FilesBinding,
    host: &HostBridge,
    guards: Memo<GuardSnapshot>,
) -> FilesModel {
    FilesModel {
        request: host.snapshot.connection_epoch.get(),
        connected: host.snapshot.connected.get(),
        selected: host
            .snapshot
            .workspace_id
            .get()
            .and_then(|id| serde_json::from_str::<WorkspaceKey>(&id).ok()),
        files: state.view.get(),
        active_file: host
            .snapshot
            .active_resource
            .get()
            .filter(|resource| resource.kind == FILE_KIND)
            .and_then(|resource| parse_file_resource(&resource, None).1),
        composing: guards.get().is_active(GuardKind::ImeComposition),
    }
}

struct FilesDrawerProvider {
    state: SharedState,
}

impl PanelProvider for FilesDrawerProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(
            FILES_DRAWER_KIND,
            SurfaceSlot::RightDrawer,
            MountMode::Inline,
        )
        .with_drawer(
            DrawerSpec::new(
                FILES_DRAWER_KIND,
                crate::i18n::FilesMessage::FilePanelHeading,
                "files",
                10,
            )
            .with_width_policy(fixed_width_policy(DrawerWidthRange::new(
                320.0, 288.0, 480.0,
            ))),
        )
    }

    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        Some("files.drawer".to_owned())
    }

    fn instantiate(&self, _resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let state = shared_state(&self.state);
        Box::new(FilesDrawerInstance {
            state,
            host: host.clone(),
            guards: host.guards().snapshot(),
            visible: host.snapshot.visible,
            copy: host.snapshot.locale,
        })
    }
}

struct FilesDrawerInstance {
    state: Rc<FilesBinding>,
    host: HostBridge,
    guards: Memo<GuardSnapshot>,
    visible: Memo<bool>,
    copy: FileCopy,
}

impl PanelInstance for FilesDrawerInstance {
    fn mount(&self) -> AnyElement {
        let feedback_host = self.host.clone();
        provide_context(FilesFeedback(Rc::new(move |message, level| {
            feedback_host.dispatch(HostCommand::ShowToast { message, level });
        })));
        let reconnect_host = self.host.clone();
        provide_context(FilesLinkState(self.host.snapshot.link_phase));
        provide_context(FilesReconnect(Rc::new(move || {
            reconnect_host.dispatch(HostCommand::RequestReconnect);
        })));
        provide_context(self.state.inline_create(self.copy));
        provide_context(self.state.inline_rename(self.copy));
        provide_context(self.state.resource_mutators(self.guards));
        let create_composing = self.state.create.active();
        let rename_mutations = self.state.mutations.active();
        let composing_guard = self.host.clone();
        let lease = Rc::new(RefCell::new(None::<GuardLease>));
        effect(move || {
            let create_active = create_composing
                .get()
                .is_some_and(|form| form.composing.get());
            let rename_active = rename_mutations.with(|mutation| {
                matches!(
                    mutation.as_ref(),
                    Some(crate::view::files::form::FileMutation::Rename {
                        tab_guard: None,
                        composing,
                        ..
                    }) if composing.get()
                )
            });
            if create_active || rename_active {
                if lease.borrow().is_none() {
                    *lease.borrow_mut() =
                        Some(composing_guard.acquire_guard(GuardKind::ImeComposition));
                }
            } else {
                lease.borrow_mut().take();
            }
        });

        let model_state = self.state.clone();
        let host = self.host.clone();
        let guards = self.guards;
        let model = Prop::bind(move || read_files_model(&model_state, &host, guards));
        let submit: Submit = {
            let state = self.state.clone();
            Rc::new(move |intent| state.submit(intent).map_err(UiText::verbatim))
        };
        let open: Open = {
            let state = self.state.clone();
            let host = self.host.clone();
            Rc::new(move |scope, file| {
                if let Some(editor) = state.editor(&scope.workspace) {
                    let _ = editor.open(scope.clone(), file.clone());
                }
                host.dispatch(HostCommand::OpenPanel {
                    slot: SurfaceSlot::Tiling,
                    resource: identity::tab_key(&scope.workspace, &file),
                    placement: PlacementHint::NewStage,
                });
                Ok(())
            })
        };
        let create: Create = {
            let state = self.state.clone();
            let guards = self.guards;
            Rc::new(move |target, trigger| {
                let blocked = guards.with_untracked(|g| {
                    g.is_active(GuardKind::ImeComposition)
                        || g.is_active(GuardKind::NavigationBlock)
                        || g.is_active(GuardKind::ModalConfirm)
                });
                start_create(&state, target, trigger, blocked)
            })
        };
        files_panel(model, submit, open, create, self.visible, self.copy).into_element()
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
