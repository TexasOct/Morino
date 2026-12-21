use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    ApproxTextEngine, Core, Size,
    element::{Root, reactive::Runtime},
    prelude::{IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with},
};
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::{
    settings::locale::SupportedLocale,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use octarium_i18n::I18n;
use octarium_ui_surface::plugin::{
    FontTokens, HostBridge, HostDependencies, HostSnapshot, MountMode, PanelProvider,
    PluginRegistry, ResourceKey, SurfaceSlot,
};

use super::{
    FILE_KIND, FILES_DRAWER_KIND, FileProvider, FilesPlugin, parse_file_resource,
    worker::FilesBinding,
};

fn snapshot() -> HostSnapshot {
    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    HostSnapshot {
        compact: computed(|| false),
        single_pane: computed(|| false),
        keyboard_visible: computed(|| false),
        connected: computed(|| true),
        link_phase: computed(|| octarium_ui_surface::plugin::LinkPhase::Connected),
        visible: computed(|| true),
        focused: computed(|| true),
        window_foreground: computed(|| true),
        maximized: computed(|| false),
        bounds: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        header_visible: computed(|| true),
        clip_scope: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        leaf_id: computed(|| Some(0)),
        connection_epoch: computed(|| 0),
        active_resource: computed(|| None),
        placements: computed(Vec::new),
        leaves: computed(Vec::new),
        visible_resources: computed(Vec::new),
        tucked_resources: computed(Vec::new),
        stage_placements: computed(Vec::new),
        workspace_id: computed(|| Some("workspace".to_owned())),
        locale,
        font_tokens: computed(FontTokens::default),
    }
}

#[test]
fn the_file_plugin_registers_editor_and_drawer_with_plugin_owned_state() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let plugin = FilesPlugin::new();
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();

    let descriptor = registry.descriptor(FILE_KIND).unwrap();
    assert_eq!(descriptor.slot, SurfaceSlot::Tiling);
    assert_eq!(descriptor.mount_mode, MountMode::RetainedLayer);
    assert!(descriptor.persisted);
    assert_eq!(descriptor.close_order_weight, 30);

    let drawer_descriptor = registry.descriptor(FILES_DRAWER_KIND).unwrap();
    assert_eq!(drawer_descriptor.slot, SurfaceSlot::RightDrawer);
    assert_eq!(drawer_descriptor.mount_mode, MountMode::Inline);

    let host = HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})));
    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let file = WorkspaceFileId::new("src/lib.rs").unwrap();
    let resource = crate::plugin::identity::tab_key(&workspace, &file);

    let provider = FileProvider {
        state: plugin.state.clone(),
    };
    assert_eq!(provider.merge_key(&resource), Some(resource.key.clone()));
    let instance = provider.instantiate(resource, host.clone());

    let presentation = instance.tab_presentation().unwrap();
    assert_eq!(presentation.title.get(), "lib.rs");
    assert!(!presentation.dirty.get());

    let binding = plugin.state.get_or_init(|| FilesBinding::new(None)).clone();
    binding.dirty_files.update(|dirty| {
        dirty.insert((workspace.clone(), file.clone()), true);
    });
    assert!(presentation.dirty.get());
    assert_eq!(presentation.title.get(), "lib.rs •");

    assert!(instance.begin_close().unwrap().is_none());
}

#[component]
fn FileHarness() -> impl IntoElement {
    let plugin = FilesPlugin::new();
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();
    let host = HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})));
    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let file = WorkspaceFileId::new("src/lib.rs").unwrap();
    let resource = crate::plugin::identity::tab_key(&workspace, &file);
    let provider = registry.provider(FILE_KIND).unwrap();
    provider.instantiate(resource, host).mount()
}

#[test]
fn the_file_panel_mounts_in_a_core_harness() {
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<FileHarness>(|| ()));
    core.commit().unwrap();
}

#[test]
fn parse_file_resource_handles_json_and_plain_paths() {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let file = WorkspaceFileId::new("crates/core/main.rs").unwrap();
    let tab = crate::plugin::identity::tab_key(&workspace, &file);
    assert_eq!(
        parse_file_resource(&tab, None),
        (
            Some(workspace.clone()),
            Some(file.clone()),
            "main.rs".to_owned()
        )
    );
    let retained =
        crate::plugin::identity::FileResource::new(workspace.clone(), file.clone(), 4).id();
    assert_eq!(
        parse_file_resource(&retained, None),
        (Some(workspace.clone()), Some(file), "main.rs".to_owned())
    );
    let plain = ResourceKey::new(FILE_KIND, "src/lib.rs");
    let (_, parsed_file, name) = parse_file_resource(&plain, Some(workspace));
    assert_eq!(parsed_file.unwrap().to_string(), "src/lib.rs");
    assert_eq!(name, "lib.rs");
}

#[test]
fn link_services_open_workspace_files_set_line_jump_and_respect_guards() {
    use std::sync::Arc;

    use octarium_api::{BackendError, ServiceId};
    use octarium_ui_core::runtime::scope::ScopeStamp;
    use octarium_ui_kit::file_links::{FileOpenHost, FileTarget};
    use octarium_ui_surface::plugin::{GuardKind, HostCommand, PlacementHint};
    use octarium_ui_text::markdown::ImageSourceHost;

    use super::worker::FilesBackend;
    use crate::{
        browser::{FilesIntent, FilesView},
        create::coordinator::RootTicket,
        plugin::{FilesPublications, build},
        runtime::{FileCreateCapture, FilesWorkspaceOwner},
    };

    struct MockFilesBackend {
        editor: crate::editor::Editor,
        publications: FilesPublications,
    }

    impl FilesBackend for MockFilesBackend {
        fn submit(&self, _intent: FilesIntent) -> Result<(), String> {
            Ok(())
        }

        fn editor(&self, workspace: &WorkspaceKey) -> Option<crate::editor::Editor> {
            (self.editor.workspace() == workspace).then(|| self.editor.clone())
        }

        fn retained_editors(&self) -> Option<Vec<crate::editor::Editor>> {
            Some(vec![self.editor.clone()])
        }

        fn prepare_file_directory(
            &self,
            _capture: FileCreateCapture,
            _parent_relative: String,
        ) -> Result<RootTicket, BackendError> {
            unreachable!("not used")
        }

        fn withdraw_file_create(&self) {}

        fn publications(&self) -> FilesPublications {
            self.publications.clone()
        }

        fn image_requests(
            &self,
            _workspace: &WorkspaceKey,
        ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
            None
        }

        fn mutate(
            &self,
            _target: crate::mutate::MutationTarget,
            _service: ServiceId,
            _mutation: crate::mutate::TreeMutation,
        ) -> Result<
            tokio::task::JoinHandle<Result<(), octarium_domain::files::FileOperationError>>,
            octarium_domain::files::FileOperationError,
        > {
            unreachable!("not used")
        }
    }

    struct DummyOwner;
    impl FilesWorkspaceOwner for DummyOwner {
        fn key(&self) -> &WorkspaceKey {
            unreachable!()
        }
        fn workspace_root(&self) -> &std::path::Path {
            unreachable!()
        }
        fn requests(&self) -> &Arc<octarium_ui_core::ipc::request::Requests> {
            unreachable!()
        }
        fn register_file_creation(&self) -> crate::create::FileCreateTarget {
            unreachable!()
        }
        fn cached_session_keys(&self) -> Vec<octarium_api::SessionKey> {
            Vec::new()
        }
        fn supports_directory_patches(&self) -> bool {
            false
        }
        fn daemon_service_id(&self) -> Result<ServiceId, String> {
            unreachable!()
        }
    }

    struct DummyHost;
    impl crate::runtime::DraftPersistenceHost<DummyOwner> for DummyHost {
        type Control = ();
        type Seed = ();
        fn fetch_seed(
            &self,
            _control: (),
            _dir: std::path::PathBuf,
            _backend: BackendId,
        ) -> crate::runtime::SeedFuture<Self::Seed> {
            Box::pin(async { Ok(None) })
        }
        fn open_drafts(
            &self,
            _control: &(),
            _dir: &std::path::Path,
            _workspace: &Arc<DummyOwner>,
            _seed: Option<()>,
            _scope: octarium_api::DraftScope,
        ) -> Result<Arc<dyn octarium_api::files::FilesClientPersistence>, String> {
            unreachable!()
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let plugin = FilesPlugin::new();
    let commands: Rc<RefCell<Vec<HostCommand>>> = Rc::default();
    let recorded = commands.clone();
    let host = HostBridge::new(
        snapshot(),
        HostDependencies::new(Rc::new(move |cmd| {
            recorded.borrow_mut().push(cmd);
        })),
    );
    // Registering before the worker initializes `plugin.state` must not panic or lock in empty state.
    plugin.install_link_services(host.clone());
    assert!(host.service::<ImageSourceHost>().is_some());
    let file_host = host
        .service::<FileOpenHost>()
        .expect("FileOpenHost registered");

    // Missing workspace reports an error toast without panicking.
    assert!((file_host.open)(&FileTarget {
        original: "src/main.rs".into(),
        path: "src/main.rs".into(),
        line: None,
        column: None,
        anchor: None,
    }));
    assert!(matches!(
        commands.borrow().last(),
        Some(HostCommand::ShowToast { .. })
    ));

    // Attach binding + mounted editor for `/repo`.
    let (editor, scope) =
        crate::editor::tests::mounted_documents(&["src/main.rs", "crates/lib.rs"]);
    let workspace = scope.workspace.clone();
    let service = ServiceId {
        backend: workspace.backend.clone(),
        epoch: 1,
    };
    let env = octarium_ui_core::runtime::worker::RuntimeEnv {
        request: Arc::new(std::sync::atomic::AtomicU64::new(scope.request)),
        stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        client_directory: std::path::PathBuf::from("/tmp"),
        worker_notify: Arc::new(tokio::sync::Notify::new()),
        ui_wake: Arc::new(tokio::sync::Notify::new()),
    };
    let (handle, _) = build::<DummyOwner, DummyHost>(&env, DummyHost);
    let binding = FilesBinding::new(Some(Rc::new(MockFilesBackend {
        editor,
        publications: handle.publications(),
    })));
    binding.scope.set(ScopeStamp {
        request: scope.request,
        service: Some(service),
        workspace: Some(workspace.clone()),
    });
    binding.view.set(FilesView {
        scope: Some(scope),
        workspace_root: Some(std::path::PathBuf::from("/repo")),
        ..FilesView::default()
    });
    assert!(plugin.state.set(binding.clone()).is_ok());

    // Guard blocks file link navigation with toast and no OpenPanel.
    commands.borrow_mut().clear();
    let lease = host.acquire_guard(GuardKind::NavigationBlock);
    assert!((file_host.open)(&FileTarget {
        original: "src/main.rs#L42".into(),
        path: "src/main.rs".into(),
        line: Some(42),
        column: None,
        anchor: None,
    }));
    assert!(matches!(
        commands.borrow().as_slice(),
        [HostCommand::ShowToast { .. }]
    ));
    assert!(binding.line_jump.get_untracked().is_none());
    drop(lease);

    // Relative path with `#L42` opens tab + sets DocumentLineJump immediately.
    commands.borrow_mut().clear();
    assert!((file_host.open)(&FileTarget {
        original: "src/main.rs#L42".into(),
        path: "src/main.rs".into(),
        line: Some(42),
        column: None,
        anchor: None,
    }));
    let expected_rel =
        crate::plugin::identity::tab_key(&workspace, &WorkspaceFileId::new("src/main.rs").unwrap());
    assert!(matches!(
        commands.borrow().as_slice(),
        [HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource,
            placement: PlacementHint::NewStage,
        }] if resource == &expected_rel
    ));
    assert_eq!(
        binding.line_jump.get_untracked().as_ref().map(|j| j.line),
        Some(42)
    );

    // Absolute path without line clears stale line jump and opens tab.
    commands.borrow_mut().clear();
    assert!((file_host.open)(&FileTarget {
        original: "/repo/crates/lib.rs".into(),
        path: "/repo/crates/lib.rs".into(),
        line: None,
        column: None,
        anchor: None,
    }));
    let expected_abs = crate::plugin::identity::tab_key(
        &workspace,
        &WorkspaceFileId::new("crates/lib.rs").unwrap(),
    );
    assert!(matches!(
        commands.borrow().as_slice(),
        [HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource,
            placement: PlacementHint::NewStage,
        }] if resource == &expected_abs
    ));
    assert!(binding.line_jump.get_untracked().is_none());
}

#[test]
fn files_plugin_registers_link_services_on_frame_ready_and_reports_dirty_close_custody() {
    use octarium_ui_kit::file_links::FileOpenHost;
    use octarium_ui_surface::frame::{FrameServices, FrameState, close::CloseKind};
    use octarium_ui_text::markdown::ImageSourceHost;

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let mut registry = PluginRegistry::new();
    let plugin = FilesPlugin::new();
    registry.install(&plugin).unwrap();

    let services = FrameServices::default();
    let frame = FrameState::new(
        registry,
        snapshot(),
        services.clone(),
        [0.0, 0.0, 1280.0, 800.0],
    );
    assert!(services.services.contains::<ImageSourceHost>());
    assert!(services.services.contains::<FileOpenHost>());
    drop(frame);

    let (_editor, scope) = crate::editor::tests::mounted_documents(&["src/dirty.rs"]);
    let binding = FilesBinding::new(None);
    binding.dirty_files.set(std::collections::HashMap::from([(
        (
            scope.workspace.clone(),
            WorkspaceFileId::new("src/dirty.rs").unwrap(),
        ),
        true,
    )]));
    let _ = plugin.state.set(binding);

    let connected = nsh_core::prelude::signal(true);
    let mut snap = snapshot();
    snap.connected = computed(move || connected.get());
    let host = HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})));
    let provider = FileProvider {
        state: plugin.state.clone(),
    };
    let dirty_key = crate::plugin::identity::tab_key(
        &scope.workspace,
        &WorkspaceFileId::new("src/dirty.rs").unwrap(),
    );
    let clean_key = crate::plugin::identity::tab_key(
        &scope.workspace,
        &WorkspaceFileId::new("src/clean.rs").unwrap(),
    );

    let dirty_panel = provider.instantiate(dirty_key, host.clone());
    let clean_panel = provider.instantiate(clean_key, host);
    assert_eq!(clean_panel.close_kind(), CloseKind::Direct);
    assert!(matches!(dirty_panel.close_kind(), CloseKind::Decide(_)));

    connected.set(false);
    assert!(matches!(dirty_panel.close_kind(), CloseKind::Confirm(_)));
    assert!(
        provider
            .close_summary(&[dirty_panel.as_ref(), clean_panel.as_ref()])
            .is_some()
    );
    assert!(provider.close_summary(&[clean_panel.as_ref()]).is_none());
}

#[test]
fn poll_preserves_pending_publication_across_workspace_switch_and_rehydrates_from_snapshot() {
    use std::sync::Arc;

    use octarium_api::{BackendError, ServiceId};
    use octarium_ui_core::runtime::scope::ScopeStamp;

    use super::worker::FilesBackend;
    use crate::{
        browser::{FilesIntent, FilesScope, FilesView},
        create::coordinator::RootTicket,
        plugin::{FilesPublication, FilesPublications, build},
        runtime::{FileCreateCapture, FilesWorkspaceOwner},
    };

    struct TestBackend {
        publications: FilesPublications,
    }

    impl FilesBackend for TestBackend {
        fn submit(&self, _intent: FilesIntent) -> Result<(), String> {
            Ok(())
        }
        fn editor(&self, _workspace: &WorkspaceKey) -> Option<crate::editor::Editor> {
            None
        }
        fn retained_editors(&self) -> Option<Vec<crate::editor::Editor>> {
            None
        }
        fn prepare_file_directory(
            &self,
            _capture: FileCreateCapture,
            _parent_relative: String,
        ) -> Result<RootTicket, BackendError> {
            unreachable!()
        }
        fn withdraw_file_create(&self) {}
        fn publications(&self) -> FilesPublications {
            self.publications.clone()
        }
        fn image_requests(
            &self,
            _workspace: &WorkspaceKey,
        ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
            None
        }

        fn mutate(
            &self,
            _target: crate::mutate::MutationTarget,
            _service: ServiceId,
            _mutation: crate::mutate::TreeMutation,
        ) -> Result<
            tokio::task::JoinHandle<Result<(), octarium_domain::files::FileOperationError>>,
            octarium_domain::files::FileOperationError,
        > {
            unreachable!("not used")
        }
    }

    struct DummyOwner;
    impl FilesWorkspaceOwner for DummyOwner {
        fn key(&self) -> &WorkspaceKey {
            unreachable!()
        }
        fn workspace_root(&self) -> &std::path::Path {
            unreachable!()
        }
        fn requests(&self) -> &Arc<octarium_ui_core::ipc::request::Requests> {
            unreachable!()
        }
        fn register_file_creation(&self) -> crate::create::FileCreateTarget {
            unreachable!()
        }
        fn cached_session_keys(&self) -> Vec<octarium_api::SessionKey> {
            Vec::new()
        }
        fn supports_directory_patches(&self) -> bool {
            false
        }
        fn daemon_service_id(&self) -> Result<ServiceId, String> {
            unreachable!()
        }
    }

    struct DummyHost;
    impl crate::runtime::DraftPersistenceHost<DummyOwner> for DummyHost {
        type Control = ();
        type Seed = ();
        fn fetch_seed(
            &self,
            _control: (),
            _dir: std::path::PathBuf,
            _backend: BackendId,
        ) -> crate::runtime::SeedFuture<Self::Seed> {
            Box::pin(async { Ok(None) })
        }
        fn open_drafts(
            &self,
            _control: &(),
            _dir: &std::path::Path,
            _workspace: &Arc<DummyOwner>,
            _seed: Option<()>,
            _scope: octarium_api::DraftScope,
        ) -> Result<Arc<dyn octarium_api::files::FilesClientPersistence>, String> {
            unreachable!()
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let env = octarium_ui_core::runtime::worker::RuntimeEnv {
        request: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        client_directory: std::path::PathBuf::from("/tmp"),
        worker_notify: Arc::new(tokio::sync::Notify::new()),
        ui_wake: Arc::new(tokio::sync::Notify::new()),
    };
    let (handle, _) = build::<DummyOwner, DummyHost>(&env, DummyHost);
    let publications = handle.publications();
    let binding = FilesBinding::new(Some(Rc::new(TestBackend {
        publications: publications.clone(),
    })));

    let backend_id = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend_id.clone(),
        epoch: 1,
    };
    let ws_a = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::new(),
    };
    let ws_b = WorkspaceKey {
        backend: backend_id,
        workspace: WorkspaceId::new(),
    };
    let scope_a = ScopeStamp {
        request: 1,
        service: Some(service.clone()),
        workspace: Some(ws_a.clone()),
    };
    let scope_b = ScopeStamp {
        request: 2,
        service: Some(service),
        workspace: Some(ws_b.clone()),
    };

    let pub_a = FilesPublication {
        view: FilesView {
            scope: Some(FilesScope {
                workspace: ws_a,
                request: 1,
                incarnation: 1,
            }),
            workspace_root: Some("/repo-a".into()),
            ..FilesView::default()
        },
        editor_error: None,
    };
    let pub_b = FilesPublication {
        view: FilesView {
            scope: Some(FilesScope {
                workspace: ws_b,
                request: 2,
                incarnation: 1,
            }),
            workspace_root: Some("/repo-b".into()),
            ..FilesView::default()
        },
        editor_error: None,
    };

    handle.publish_for_test(scope_a.clone(), pub_a);
    binding.poll(&scope_a);
    assert_eq!(
        binding.view.get_untracked().workspace_root,
        Some(std::path::PathBuf::from("/repo-a"))
    );

    // Worker switches and publishes B before UI updates to scope B; polling A must NOT drop B.
    handle.publish_for_test(scope_b.clone(), pub_b);
    binding.poll(&scope_a);
    assert_eq!(
        binding.view.get_untracked().workspace_root,
        Some(std::path::PathBuf::from("/repo-a"))
    );

    // Once UI moves to scope B, poll takes the preserved publication for B.
    binding.poll(&scope_b);
    assert_eq!(
        binding.view.get_untracked().workspace_root,
        Some(std::path::PathBuf::from("/repo-b"))
    );

    // Even if the slot was already drained earlier, switching to scope B re-hydrates from latest snapshot.
    assert!(publications.try_take().is_none());
    binding.poll(&scope_a);
    assert!(binding.view.get_untracked().workspace_root.is_none());
    binding.poll(&scope_b);
    assert_eq!(
        binding.view.get_untracked().workspace_root,
        Some(std::path::PathBuf::from("/repo-b"))
    );
}

#[test]
fn files_drawer_rename_delete_and_file_tab_rename_wire_mutations_and_guards() {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use nsh_core::{
        EventKind, EventPayload, MountItem, NodeId, PayloadValue,
        element::JsEvent,
        prelude::{Element, ParentElement, Signal, Styled, element_ref, signal},
    };
    use octarium_api::{BackendError, ServiceId};
    use octarium_domain::files::FileOperationError;
    use octarium_sync::PoisonExt;
    use octarium_ui_core::runtime::scope::ScopeStamp;
    use octarium_ui_surface::plugin::{GuardKind, HostDependencies};

    use super::worker::FilesBackend;
    use crate::{
        FilesTreePath, TreeProjectionItem, TreeProjectionKey, TreeProjectionKind,
        browser::{FilesIntent, FilesScope, FilesView},
        create::coordinator::RootTicket,
        mutate::{MutationTarget, TreeMutation},
        plugin::{FilesPublication, FilesPublications, build},
        runtime::{FileCreateCapture, FilesWorkspaceOwner},
    };

    type MutationCall = (String, String, ServiceId);
    struct MutationBackend {
        publications: FilesPublications,
        calls: Arc<Mutex<Vec<MutationCall>>>,
        next_result: Arc<Mutex<Result<(), FileOperationError>>>,
    }

    impl FilesBackend for MutationBackend {
        fn submit(&self, _intent: FilesIntent) -> Result<(), String> {
            Ok(())
        }
        fn editor(&self, _workspace: &WorkspaceKey) -> Option<crate::editor::Editor> {
            None
        }
        fn retained_editors(&self) -> Option<Vec<crate::editor::Editor>> {
            None
        }
        fn prepare_file_directory(
            &self,
            _capture: FileCreateCapture,
            _parent_relative: String,
        ) -> Result<RootTicket, BackendError> {
            unreachable!()
        }
        fn withdraw_file_create(&self) {}
        fn publications(&self) -> FilesPublications {
            self.publications.clone()
        }
        fn image_requests(
            &self,
            _workspace: &WorkspaceKey,
        ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
            None
        }
        fn mutate(
            &self,
            target: MutationTarget,
            service: ServiceId,
            mutation: TreeMutation,
        ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError>
        {
            let kind = match &mutation {
                TreeMutation::Rename(name) => format!("rename:{name}"),
                TreeMutation::Delete => "delete".to_owned(),
            };
            self.calls.lock_or_recover().push((
                target.file.as_path().display().to_string(),
                kind,
                service,
            ));
            let res = self.next_result.lock_or_recover().clone();
            Ok(octarium_ui_core::ipc::async_runtime::spawn(
                async move { res },
            ))
        }
    }

    struct DummyOwner;
    impl FilesWorkspaceOwner for DummyOwner {
        fn key(&self) -> &WorkspaceKey {
            unreachable!()
        }
        fn workspace_root(&self) -> &std::path::Path {
            unreachable!()
        }
        fn requests(&self) -> &Arc<octarium_ui_core::ipc::request::Requests> {
            unreachable!()
        }
        fn register_file_creation(&self) -> crate::create::FileCreateTarget {
            unreachable!()
        }
        fn cached_session_keys(&self) -> Vec<octarium_api::SessionKey> {
            Vec::new()
        }
        fn supports_directory_patches(&self) -> bool {
            false
        }
        fn daemon_service_id(&self) -> Result<ServiceId, String> {
            unreachable!()
        }
    }

    struct DummyHost;
    impl crate::runtime::DraftPersistenceHost<DummyOwner> for DummyHost {
        type Control = ();
        type Seed = ();
        fn fetch_seed(
            &self,
            _control: (),
            _dir: std::path::PathBuf,
            _backend: BackendId,
        ) -> crate::runtime::SeedFuture<Self::Seed> {
            Box::pin(async { Ok(None) })
        }
        fn open_drafts(
            &self,
            _control: &(),
            _dir: &std::path::Path,
            _workspace: &Arc<DummyOwner>,
            _seed: Option<()>,
            _scope: octarium_api::DraftScope,
        ) -> Result<Arc<dyn octarium_api::files::FilesClientPersistence>, String> {
            unreachable!()
        }
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let _rt_guard = rt.enter();
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock_guard = clock.enter();

    let env = octarium_ui_core::runtime::worker::RuntimeEnv {
        request: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        client_directory: std::path::PathBuf::from("/tmp"),
        worker_notify: Arc::new(tokio::sync::Notify::new()),
        ui_wake: Arc::new(tokio::sync::Notify::new()),
    };
    let (handle, _) = build::<DummyOwner, DummyHost>(&env, DummyHost);
    let publications = handle.publications();

    let backend_id = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend_id.clone(),
        epoch: 1,
    };
    let workspace = WorkspaceKey {
        backend: backend_id,
        workspace: WorkspaceId::new(),
    };
    let file = WorkspaceFileId::new("src/lib.rs").unwrap();
    let files_scope = FilesScope {
        workspace: workspace.clone(),
        request: 1,
        incarnation: 1,
    };
    let lib_path = FilesTreePath::entry("src/lib.rs").unwrap();
    let src_path = FilesTreePath::entry("src").unwrap();
    let tree = TreeProjectionItem {
        key: TreeProjectionKey::Node(FilesTreePath::Root),
        path: FilesTreePath::Root,
        name: "/repo".into(),
        kind: TreeProjectionKind::Directory,
        is_symlink: false,
        expanded: true,
        children: vec![TreeProjectionItem {
            key: TreeProjectionKey::Node(src_path.clone()),
            path: src_path,
            name: "src".into(),
            kind: TreeProjectionKind::Directory,
            is_symlink: false,
            expanded: true,
            children: vec![TreeProjectionItem {
                key: TreeProjectionKey::Node(lib_path.clone()),
                path: lib_path,
                name: "lib.rs".into(),
                kind: TreeProjectionKind::File,
                is_symlink: false,
                expanded: false,
                children: Vec::new(),
            }],
        }],
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let next_result = Arc::new(Mutex::new(Ok(())));
    let scope_stamp = ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(workspace.clone()),
    };
    handle.publish_for_test(
        scope_stamp.clone(),
        FilesPublication {
            view: FilesView {
                scope: Some(files_scope),
                workspace_root: Some("/repo".into()),
                tree: Some(tree),
                ..FilesView::default()
            },
            editor_error: None,
        },
    );

    type SeedState = (
        FilesPublications,
        Arc<Mutex<Vec<MutationCall>>>,
        Arc<Mutex<Result<(), FileOperationError>>>,
        ScopeStamp,
        WorkspaceKey,
        WorkspaceFileId,
    );
    thread_local! {
        static SEED: RefCell<Option<SeedState>> = const { RefCell::new(None) };
        static HOST: RefCell<Option<(HostBridge, Signal<bool>)>> = const { RefCell::new(None) };
        static COMMANDS: RefCell<Vec<octarium_ui_surface::plugin::HostCommand>> =
            const { RefCell::new(Vec::new()) };
    }
    COMMANDS.with(|slot| slot.borrow_mut().clear());
    SEED.with(|slot| {
        *slot.borrow_mut() = Some((
            publications,
            calls.clone(),
            next_result.clone(),
            scope_stamp,
            workspace,
            file,
        ));
    });
    HOST.with(|slot| *slot.borrow_mut() = None);

    #[component]
    fn FilesMutationHarness() -> impl IntoElement {
        use nsh_core::prelude::view;

        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let _occlusion = octarium_ui_kit::occlusion::Occlusion::install();
        let (publications, calls, next_result, scope_stamp, workspace, file) =
            SEED.with(|slot| slot.borrow_mut().take().unwrap());
        let connected = signal(true);
        let mut snap = snapshot();
        snap.connected = computed(move || connected.get());
        snap.connection_epoch = computed(|| 1);
        let ws_json = serde_json::to_string(&workspace).unwrap();
        snap.workspace_id = computed(move || Some(ws_json.clone()));
        let host = HostBridge::new(
            snap,
            HostDependencies::new(Rc::new(|command| {
                COMMANDS.with(|slot| slot.borrow_mut().push(command));
            })),
        );
        let binding = FilesBinding::new(Some(Rc::new(MutationBackend {
            publications,
            calls,
            next_result,
        })));
        binding.poll(&scope_stamp);

        let plugin = FilesPlugin::new();
        let _ = plugin.state.set(binding.clone());
        let mut registry = PluginRegistry::new();
        registry.install(&plugin).unwrap();

        let drawer = registry
            .provider(FILES_DRAWER_KIND)
            .unwrap()
            .instantiate(ResourceKey::new(FILES_DRAWER_KIND, "drawer"), host.clone());
        let file_provider = registry.provider(FILE_KIND).unwrap();
        let file_instance = file_provider.instantiate(
            crate::plugin::identity::tab_key(&workspace, &file),
            host.clone(),
        );
        let overlay = file_provider
            .mount_shell_overlay(host.clone())
            .expect("files mutation overlay");
        let tab_editor = file_instance
            .tab_inline_editor()
            .expect("file tab inline editor");
        let entries = Rc::new(file_instance.tab_menu_entries());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "rename");
        let open_entries = entries.clone();
        let disabled_entries = entries;
        let tab_btn = element_ref();
        HOST.with(|slot| *slot.borrow_mut() = Some((host, connected)));

        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                nsh_base::button()
                    .element_ref(&tab_btn)
                    .accessibility_label(|| Some("Open file tab rename".into()))
                    .disabled(move || (disabled_entries[0].disabled)())
                    .on_press(move || (open_entries[0].on_select)(tab_btn)),
            )
            .child(
                nsh_base::button()
                    .accessibility_label(|| Some("Toggle files connection".into()))
                    .on_press(move || connected.update(|c| *c = !*c)),
            )
            .child(nsh_core::prelude::each(
                move || tab_editor.active.get().into_iter().collect::<Vec<_>>(),
                Rc::as_ptr,
                move |_, _| (tab_editor.mount)(),
            ))
            .child(drawer.mount())
            .child(overlay)
    }

    let size = Size::new(Points(1000.0), Points(800.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_appearance(nsh_core::platform::Appearance::Light);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<FilesMutationHarness>(|| ()));

    #[derive(Default)]
    struct Capture {
        parents: std::collections::HashMap<NodeId, NodeId>,
        context_hosts: std::collections::HashSet<NodeId>,
        labels: std::collections::HashMap<NodeId, String>,
        ids: std::collections::HashMap<String, NodeId>,
        input_values: std::collections::HashMap<NodeId, String>,
        disabled: std::collections::HashMap<NodeId, bool>,
        texts: std::collections::HashMap<NodeId, String>,
    }
    impl Capture {
        fn drain(&mut self, core: &mut Core<ApproxTextEngine>) {
            for _ in 0..24 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => {
                            core.component_layout(host, id, &listener, frame);
                        }
                        JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::Insert { parent, child, .. } => {
                            self.parents.insert(child, parent);
                        }
                        MountItem::Events { id, events } => {
                            if events.contains(EventKind::ContextMenu) {
                                self.context_hosts.insert(id);
                            }
                        }
                        MountItem::ViewProps { id, props } => {
                            self.ids.retain(|_, node| *node != id);
                            if let Some(test_id) = props.test_id {
                                self.ids.insert(test_id.to_string(), id);
                            }
                            if let Some(label) = props.accessibility.label {
                                self.labels.insert(id, label.to_string());
                            }
                            self.disabled.insert(id, props.accessibility.state.disabled);
                        }
                        MountItem::InputValue { id, text, .. } => {
                            self.input_values.insert(id, text);
                        }
                        MountItem::Text { id, text, .. } => {
                            self.texts.insert(id, text.text.to_string());
                        }
                        MountItem::Delete { id } => {
                            self.parents.remove(&id);
                            self.context_hosts.remove(&id);
                            self.labels.remove(&id);
                            self.ids.retain(|_, node| *node != id);
                            self.input_values.remove(&id);
                            self.disabled.remove(&id);
                            self.texts.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
        fn open_row_context(&mut self, core: &mut Core<ApproxTextEngine>, label: &str) {
            let mut id = self
                .labels
                .iter()
                .find_map(|(id, l)| (l == label).then_some(*id))
                .expect("row label");
            while !self.context_hosts.contains(&id) {
                id = self.parents[&id];
            }
            assert!(core.component_event(
                id,
                EventKind::ContextMenu,
                &EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
                    nsh_core::Point::new(Points(4.0), Points(5.0)),
                    nsh_core::Point::new(Points(40.0), Points(40.0)),
                    nsh_core::keymap::Modifiers::default(),
                    Some(nsh_core::PointerType::Mouse),
                )),
            ));
            self.drain(core);
        }
        fn node(&self, label: &str) -> NodeId {
            self.labels
                .iter()
                .find_map(|(id, l)| (l == label).then_some(*id))
                .unwrap_or_else(|| panic!("missing label {label:?} in {:?}", self.labels))
        }
    }

    let mut cap = Capture::default();
    cap.drain(&mut core);
    let (host, connected) = HOST.with(|slot| slot.borrow_mut().take().unwrap());

    // 1) Files tree inline rename.
    cap.open_row_context(&mut core, "Open file src/lib.rs");
    let rename_item = cap.node("Rename");
    assert!(!cap.disabled[&rename_item]);
    assert!(core.component_event(rename_item, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);

    assert!(!host.guards().is_active(GuardKind::ModalConfirm));
    let inline_input = cap.ids["shared-name-input"];
    assert_eq!(
        cap.input_values.get(&inline_input).map(String::as_str),
        Some("lib.rs")
    );
    assert!(core.component_event(
        inline_input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(true)),
            ("text", PayloadValue::Str("m".into())),
        ]),
    ));
    cap.drain(&mut core);
    assert!(host.guards().is_active(GuardKind::ImeComposition));
    assert!(core.component_event(
        inline_input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(false)),
            ("text", PayloadValue::Str(String::new())),
        ]),
    ));
    cap.drain(&mut core);
    assert!(!host.guards().is_active(GuardKind::ImeComposition));

    core.input_changed(inline_input, "main.rs", 1);
    assert!(core.component_event(
        inline_input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "main.rs".into(),
            count: 1,
        },
    ));
    cap.drain(&mut core);
    let save_inline = cap.node("Save");
    assert!(core.component_event(save_inline, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    let deadline = Instant::now() + Duration::from_secs(2);
    while cap.ids.contains_key("shared-name-input") {
        assert!(Instant::now() < deadline, "inline rename did not settle");
        rt.block_on(tokio::time::sleep(Duration::from_millis(5)));
        cap.drain(&mut core);
    }
    assert_eq!(calls.lock_or_recover().len(), 1);
    assert_eq!(calls.lock_or_recover()[0].0, "src/lib.rs");
    assert_eq!(calls.lock_or_recover()[0].1, "rename:main.rs");

    // Let the first context-menu popup finish its animated exit before reopening.
    clock.advance_to(clock.now() + Duration::from_millis(250));
    cap.drain(&mut core);

    // 2) Files tree delete confirmation dialog with failure then success.
    cap.open_row_context(&mut core, "Open file src/lib.rs");
    let delete_item = cap.node("Delete");
    assert!(!cap.disabled[&delete_item]);
    assert!(core.component_event(delete_item, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(host.guards().is_active(GuardKind::ModalConfirm));
    assert!(cap.ids.contains_key("file-delete-dialog"));

    *next_result.lock_or_recover() = Err(FileOperationError::WriteFailed("disk locked".into()));
    let delete_confirm = cap.ids["file-delete-confirm"];
    assert!(core.component_event(delete_confirm, EventKind::Press, &EventPayload::None));
    let deadline = Instant::now() + Duration::from_secs(2);
    while !COMMANDS.with(|slot| {
        slot.borrow().iter().any(|command| {
            matches!(
                command,
                octarium_ui_surface::plugin::HostCommand::ShowToast { .. }
            )
        })
    }) {
        assert!(
            Instant::now() < deadline,
            "delete error toast did not appear"
        );
        rt.block_on(tokio::time::sleep(Duration::from_millis(5)));
        cap.drain(&mut core);
    }
    assert!(
        !cap.texts.values().any(|t| t.contains("disk locked")),
        "operation failures use the window toast instead of an inline status"
    );
    assert!(host.guards().is_active(GuardKind::ModalConfirm));

    *next_result.lock_or_recover() = Ok(());
    let delete_confirm = cap.ids["file-delete-confirm"];
    assert!(core.component_event(delete_confirm, EventKind::Press, &EventPayload::None));
    let deadline = Instant::now() + Duration::from_secs(2);
    while host.guards().is_active(GuardKind::ModalConfirm) {
        assert!(Instant::now() < deadline, "delete dialog did not close");
        rt.block_on(tokio::time::sleep(Duration::from_millis(5)));
        cap.drain(&mut core);
    }
    clock.advance_to(clock.now() + Duration::from_millis(250));
    cap.drain(&mut core);
    assert!(!cap.ids.contains_key("file-delete-dialog"));
    assert_eq!(calls.lock_or_recover().last().unwrap().1, "delete");

    // 3) File tab inline rename via tab_menu_entries + tab_inline_editor.
    let tab_open = cap.node("Open file tab rename");
    let toggle_conn = cap.node("Toggle files connection");
    assert!(!cap.disabled[&tab_open]);
    assert!(core.component_event(toggle_conn, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(cap.disabled[&tab_open]);
    assert!(core.component_event(toggle_conn, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(!cap.disabled[&tab_open]);

    assert!(core.component_event(tab_open, EventKind::Press, &EventPayload::None));
    cap.drain(&mut core);
    assert!(!host.guards().is_active(GuardKind::ModalConfirm));
    assert!(!cap.ids.contains_key("shared-naming-dialog"));
    assert!(cap.ids.contains_key("tab-inline-rename"));
    let tab_input = cap.ids["shared-name-input"];
    assert_eq!(
        cap.input_values.get(&tab_input).map(String::as_str),
        Some("lib.rs")
    );
    assert!(core.component_event(
        tab_input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(true)),
            ("text", PayloadValue::Str("m".into())),
        ]),
    ));
    cap.drain(&mut core);
    assert!(host.guards().is_active(GuardKind::ImeComposition));
    assert!(core.component_event(
        tab_input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(false)),
            ("text", PayloadValue::Str(String::new())),
        ]),
    ));
    cap.drain(&mut core);
    assert!(!host.guards().is_active(GuardKind::ImeComposition));

    core.input_changed(tab_input, "mod.rs", 1);
    assert!(core.component_event(
        tab_input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "mod.rs".into(),
            count: 1,
        },
    ));
    cap.drain(&mut core);
    let save_tab = cap.node("Save");
    assert!(core.component_event(save_tab, EventKind::Press, &EventPayload::None));
    let deadline = Instant::now() + Duration::from_secs(2);
    while cap.ids.contains_key("tab-inline-rename") {
        assert!(
            Instant::now() < deadline,
            "file tab inline rename did not close"
        );
        rt.block_on(tokio::time::sleep(Duration::from_millis(5)));
        cap.drain(&mut core);
    }
    assert!(!cap.ids.contains_key("shared-name-input"));
    assert_eq!(calls.lock_or_recover().last().unwrap().1, "rename:mod.rs");

    let _ = connected;
}

#[test]
fn files_drawer_preserves_directory_context_across_session_switches_and_clears_root_on_workspace_switch()
 {
    use std::sync::Arc;

    use octarium_api::{BackendError, ServiceId, SessionKey};
    use octarium_domain::{SessionId, workspace::WorkspaceFileId};
    use octarium_ui_core::runtime::scope::ScopeStamp;
    use octarium_ui_kit::file_links::{FileOpenHost, FileTarget};

    use super::worker::FilesBackend;
    use crate::{
        FilesTreePath, TreeProjectionItem, TreeProjectionKey, TreeProjectionKind,
        browser::{FilesIntent, FilesScope, FilesView},
        create::coordinator::RootTicket,
        plugin::{FilesPublication, FilesPublications, build},
        runtime::{FileCreateCapture, FilesWorkspaceOwner},
    };

    struct ContextBackend {
        publications: FilesPublications,
    }
    impl FilesBackend for ContextBackend {
        fn submit(&self, _intent: FilesIntent) -> Result<(), String> {
            Ok(())
        }
        fn editor(&self, _workspace: &WorkspaceKey) -> Option<crate::editor::Editor> {
            None
        }
        fn retained_editors(&self) -> Option<Vec<crate::editor::Editor>> {
            None
        }
        fn prepare_file_directory(
            &self,
            _capture: FileCreateCapture,
            _parent_relative: String,
        ) -> Result<RootTicket, BackendError> {
            unreachable!()
        }
        fn withdraw_file_create(&self) {}
        fn publications(&self) -> FilesPublications {
            self.publications.clone()
        }
        fn image_requests(
            &self,
            _workspace: &WorkspaceKey,
        ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
            None
        }
        fn mutate(
            &self,
            _target: crate::mutate::MutationTarget,
            _service: ServiceId,
            _mutation: crate::mutate::TreeMutation,
        ) -> Result<
            tokio::task::JoinHandle<Result<(), octarium_domain::files::FileOperationError>>,
            octarium_domain::files::FileOperationError,
        > {
            unreachable!()
        }
    }

    struct DummyOwner;
    impl FilesWorkspaceOwner for DummyOwner {
        fn key(&self) -> &WorkspaceKey {
            unreachable!()
        }
        fn workspace_root(&self) -> &std::path::Path {
            unreachable!()
        }
        fn requests(&self) -> &Arc<octarium_ui_core::ipc::request::Requests> {
            unreachable!()
        }
        fn register_file_creation(&self) -> crate::create::FileCreateTarget {
            unreachable!()
        }
        fn cached_session_keys(&self) -> Vec<SessionKey> {
            Vec::new()
        }
        fn supports_directory_patches(&self) -> bool {
            false
        }
        fn daemon_service_id(&self) -> Result<ServiceId, String> {
            unreachable!()
        }
    }
    struct DummyHost;
    impl crate::runtime::DraftPersistenceHost<DummyOwner> for DummyHost {
        type Control = ();
        type Seed = ();
        fn fetch_seed(
            &self,
            _control: (),
            _dir: std::path::PathBuf,
            _backend: BackendId,
        ) -> crate::runtime::SeedFuture<Self::Seed> {
            Box::pin(async { Ok(None) })
        }
        fn open_drafts(
            &self,
            _control: &(),
            _dir: &std::path::Path,
            _workspace: &Arc<DummyOwner>,
            _seed: Option<()>,
            _scope: octarium_api::DraftScope,
        ) -> Result<Arc<dyn octarium_api::files::FilesClientPersistence>, String> {
            unreachable!()
        }
    }

    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let env = octarium_ui_core::runtime::worker::RuntimeEnv {
        request: Arc::new(std::sync::atomic::AtomicU64::new(1)),
        stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        client_directory: std::path::PathBuf::from("/tmp"),
        worker_notify: Arc::new(tokio::sync::Notify::new()),
        ui_wake: Arc::new(tokio::sync::Notify::new()),
    };
    let (handle, _) = build::<DummyOwner, DummyHost>(&env, DummyHost);
    let publications = handle.publications();
    let backend_id = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend_id.clone(),
        epoch: 1,
    };
    let ws_a = WorkspaceKey {
        backend: backend_id.clone(),
        workspace: WorkspaceId::new(),
    };
    let ws_b = WorkspaceKey {
        backend: backend_id,
        workspace: WorkspaceId::new(),
    };

    let plugin = FilesPlugin::new();
    let binding = FilesBinding::new(Some(Rc::new(ContextBackend {
        publications: publications.clone(),
    })));
    assert!(plugin.state.set(binding.clone()).is_ok());

    let selected_ws = nsh_core::prelude::signal(Some(serde_json::to_string(&ws_a).unwrap()));
    let active_res = nsh_core::prelude::signal(Some(ResourceKey::new(
        "session",
        serde_json::to_string(&SessionKey {
            workspace: ws_a.clone(),
            session: SessionId::new("sa-1"),
        })
        .unwrap(),
    )));
    let mut snap = snapshot();
    snap.workspace_id = computed(move || selected_ws.get());
    snap.active_resource = computed(move || active_res.get());
    let commands = Rc::new(RefCell::new(Vec::new()));
    let cmd_log = commands.clone();
    let host = HostBridge::new(
        snap,
        HostDependencies::new(Rc::new(move |c| cmd_log.borrow_mut().push(c))),
    );
    plugin.install_link_services(host.clone());

    let src_dir = TreeProjectionItem {
        key: TreeProjectionKey::Node(FilesTreePath::entry("src").unwrap()),
        path: FilesTreePath::entry("src").unwrap(),
        name: "src".into(),
        kind: TreeProjectionKind::Directory,
        is_symlink: false,
        expanded: true,
        children: vec![TreeProjectionItem {
            key: TreeProjectionKey::Node(FilesTreePath::entry("src/lib.rs").unwrap()),
            path: FilesTreePath::entry("src/lib.rs").unwrap(),
            name: "lib.rs".into(),
            kind: TreeProjectionKind::File,
            is_symlink: false,
            expanded: false,
            children: Vec::new(),
        }],
    };
    let pub_a = FilesPublication {
        view: FilesView {
            scope: Some(FilesScope {
                workspace: ws_a.clone(),
                request: 1,
                incarnation: 1,
            }),
            tree: Some(TreeProjectionItem {
                key: TreeProjectionKey::Node(FilesTreePath::Root),
                path: FilesTreePath::Root,
                name: "ws-a".into(),
                kind: TreeProjectionKind::Directory,
                is_symlink: false,
                expanded: true,
                children: vec![src_dir],
            }),
            cached_tree: None,
            workspace_root: Some(std::path::PathBuf::from("/tmp/ws-a")),
            error: None,
            preferences_error: None,
            loading: None,
            can_create_directory: true,
            preferences: Default::default(),
        },
        editor_error: None,
    };
    let scope_a = ScopeStamp {
        request: 1,
        service: Some(service.clone()),
        workspace: Some(ws_a.clone()),
    };
    handle.publish_for_test(scope_a.clone(), pub_a);
    binding.poll(&scope_a);
    assert_eq!(
        binding.view.get_untracked().workspace_root,
        Some(std::path::PathBuf::from("/tmp/ws-a"))
    );

    // Switching active session within the same workspace preserves Files tree & root path.
    active_res.set(Some(ResourceKey::new(
        "session",
        serde_json::to_string(&SessionKey {
            workspace: ws_a.clone(),
            session: SessionId::new("sa-2"),
        })
        .unwrap(),
    )));
    binding.poll(&scope_a);
    let view_after_session_switch = binding.view.get_untracked();
    assert_eq!(
        view_after_session_switch.workspace_root,
        Some(std::path::PathBuf::from("/tmp/ws-a"))
    );
    assert!(
        view_after_session_switch
            .tree
            .as_ref()
            .is_some_and(|root| root.children[0].expanded)
    );

    // Switching to another workspace immediately clears the old root path before ws_b arrives.
    selected_ws.set(Some(serde_json::to_string(&ws_b).unwrap()));
    let scope_b = ScopeStamp {
        request: 1,
        service: Some(service),
        workspace: Some(ws_b),
    };
    binding.poll(&scope_b);
    let cleared = binding.view.get_untracked();
    assert_eq!(cleared.workspace_root, None);
    assert_eq!(cleared.scope, None);

    // Relative file link must refuse when old workspace scope is gone (no stale root reuse).
    let file_host = host.service::<FileOpenHost>().expect("file open host");
    assert!((file_host.open)(&FileTarget {
        original: "src/lib.rs".into(),
        path: "src/lib.rs".into(),
        line: None,
        column: None,
        anchor: None,
    }));
    let resolved = super::resolve_link_file_id(
        &FileTarget {
            original: "src/lib.rs".into(),
            path: "src/lib.rs".into(),
            line: None,
            column: None,
            anchor: None,
        },
        cleared.workspace_root.as_deref(),
    );
    assert!(resolved.is_none());
    let _ = WorkspaceFileId::new("src/lib.rs").unwrap();
    env.stop.store(true, std::sync::atomic::Ordering::Release);
}

#[test]
fn file_instance_mounts_header_badge_and_syncs_markdown_document() {
    use nsh_core::{
        ApproxTextEngine, Core, MountItem,
        element::{ParentElement, Root},
        prelude::{IntoElement, Points, component, signal, view},
    };

    #[component]
    fn FileHeaderHarness() -> impl IntoElement {
        let (editor, scope) = crate::editor::tests::mounted_documents(&["docs/guide.md"]);
        let file = WorkspaceFileId::new("docs/guide.md").unwrap();
        let copy = snapshot().locale;
        let composing = signal(false);
        let header = crate::view::editor::FileHeaderState::new(composing, copy);
        let badge = header.view();
        let body = crate::view::editor::single_file_body(
            (Some(scope.workspace), Some(file)),
            Rc::new(move || Some(editor.clone())),
            None,
            computed(|| true),
            computed(|| true),
            composing,
            signal(None),
            copy,
            Some(header),
        );
        view().child(badge).child(body)
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<FileHeaderHarness>(|| ()));
    let mut test_ids = std::collections::HashSet::new();
    let mut labels = std::collections::HashSet::new();
    while let Some(batch) = core.commit() {
        for item in batch.items {
            match item {
                MountItem::ViewProps { props, .. } => {
                    if let Some(id) = props.test_id {
                        test_ids.insert(id.to_string());
                    }
                    if let Some(label) = props.accessibility.label {
                        labels.insert(label.to_string());
                    }
                }
                MountItem::AccessibilityLabel {
                    label: Some(label), ..
                } => {
                    labels.insert(label.to_string());
                }
                _ => {}
            }
        }
    }
    assert!(test_ids.contains("file-header-badge"));
    assert!(
        labels.contains("Save file") || labels.contains("保存文件") || labels.contains("保存"),
        "expected Save action in header badge, got labels: {labels:?}"
    );
    assert!(
        labels.contains("Preview") || labels.contains("Show preview") || labels.contains("预览"),
        "expected Preview toggle in header badge, got labels: {labels:?}"
    );
}

#[test]
fn resolve_link_file_id_handles_windows_remote_paths() {
    let target = octarium_ui_kit::file_links::FileTarget {
        original: r"C:\repo\src\lib.rs".into(),
        path: std::path::PathBuf::from(r"C:\repo\src\lib.rs"),
        line: Some(12),
        column: None,
        anchor: None,
    };
    let resolved = super::resolve_link_file_id(&target, Some(std::path::Path::new(r"C:\repo")));
    assert_eq!(
        resolved.as_ref().map(|file| file.as_path()),
        Some(std::path::Path::new("src/lib.rs"))
    );

    let rel = octarium_ui_kit::file_links::FileTarget {
        original: r"src\nested\..\main.rs".into(),
        path: std::path::PathBuf::from(r"src\nested\..\main.rs"),
        line: None,
        column: None,
        anchor: None,
    };
    let resolved_rel = super::resolve_link_file_id(&rel, Some(std::path::Path::new(r"C:\repo")));
    assert_eq!(
        resolved_rel.as_ref().map(|file| file.as_path()),
        Some(std::path::Path::new("src/main.rs"))
    );
}
