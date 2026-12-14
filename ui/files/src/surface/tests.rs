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
        connected: computed(|| true),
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
    }));
    let expected_rel =
        crate::plugin::identity::tab_key(&workspace, &WorkspaceFileId::new("src/main.rs").unwrap());
    assert!(matches!(
        commands.borrow().as_slice(),
        [HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource,
            placement: PlacementHint::ReuseOrActive,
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
            placement: PlacementHint::ReuseOrActive,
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
