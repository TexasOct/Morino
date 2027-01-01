use std::cell::Cell;

use morino_ui_kit::{design::FeedbackLevel, occlusion::Occlusion};
use morino_ui_surface::plugin::{
    AddMenuService, HostBridge, MountMode, PanelDescriptor, PanelInstance, PanelProvider,
    SurfaceSlot, TabMenuService,
};

use super::*;

struct OverlayTestProvider {
    mounted: Rc<Cell<bool>>,
    saw_contexts: Rc<Cell<bool>>,
}

impl PanelProvider for OverlayTestProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new("overlay-test", SurfaceSlot::Tiling, MountMode::Inline)
    }

    fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
        struct Empty;
        impl PanelInstance for Empty {
            fn mount(&self) -> AnyElement {
                view().into_element()
            }
        }
        Box::new(Empty)
    }

    fn mount_shell_overlay(&self, _host: HostBridge) -> Option<AnyElement> {
        self.mounted.set(true);
        let has_occlusion = use_context::<Occlusion>().is_some();
        let has_mobile = use_context::<style::MobileSurface>().is_some();
        let settings_fb = use_context::<morino_ui_settings::view::SettingsFeedback>();
        let connect = use_context::<ConnectHostTrigger>();
        let ok = has_occlusion && has_mobile && settings_fb.is_some() && connect.is_some();
        self.saw_contexts.set(ok);
        if let Some(fb) = settings_fb {
            (fb.0)("settings-toast".to_owned(), FeedbackLevel::Info);
        }
        if let Some(connect) = connect {
            (connect.0)();
        }
        Some(view().test_id("overlay-test-mounted").into_element())
    }
}

thread_local! {
    static TEST_MOUNTED: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    static TEST_CONTEXTS: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    static TEST_CORE: std::cell::RefCell<Option<Rc<ClientCore>>> =
        const { std::cell::RefCell::new(None) };
}

fn test_core(provider: Rc<dyn PanelProvider>) -> Rc<ClientCore> {
    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::I18n;
    use morino_plugin_sdk::RustPluginRegistry;
    use morino_ui_core::runtime::scope::SurfaceUpdates;
    use morino_ui_surface::{
        frame::{FrameServices, FrameState},
        plugin::{HostSnapshot, PluginRegistry},
    };
    use morino_ui_workspace::snapshot::Snapshot;
    use std::cell::RefCell;

    let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
    let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
    let host_ui = crate::core::client::HostUiSignals::new_headless();
    let mut registry = PluginRegistry::new();
    registry
        .register_provider(provider)
        .expect("unique test provider");
    let mut snapshot = HostSnapshot::new(locale);
    snapshot.compact = host_ui.compact;
    snapshot.single_pane = host_ui.single_pane;
    snapshot.keyboard_visible = host_ui.keyboard_visible;
    snapshot.window_foreground = computed(move || host_ui.window_foreground.get());
    let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
        registry,
        snapshot,
        FrameServices::default(),
        [0.0; 4],
    ))));
    let initial = Snapshot::connecting(1);
    Rc::new(ClientCore {
        link: crate::core::client::ClientLink::new(signal(initial.clone()), initial, None),
        surface: Rc::new(crate::core::surface::SurfaceCore::new(
            frame,
            locale_cell.clone(),
        )),
        updates: Rc::new(SurfaceUpdates::default()),
        locale_cell,
        settings: None,
        updates_service: None,
        presentation: None,
        syntax: None,
        rust_plugins: RustPluginRegistry::default(),
        host_ui,
        drag: crate::platform::host::Drag::headless(),
        activity_mode: signal("foregroundActive".to_owned()),
        occlusion: RefCell::new(None),
        modal_lease: RefCell::new(None),
        startup_effects_installed: std::cell::Cell::new(false),
        _power_guard: RefCell::new(None),
        bridge: crate::core::client::BridgeState::default(),
        headless: true,
    })
}

#[component]
fn ShellHostProbe() -> impl IntoElement {
    let mounted = TEST_MOUNTED.with(Rc::clone);
    let saw_contexts = TEST_CONTEXTS.with(Rc::clone);
    let core = test_core(Rc::new(OverlayTestProvider {
        mounted,
        saw_contexts,
    }));
    TEST_CORE.with(|slot| *slot.borrow_mut() = Some(core.clone()));
    install_shell_contexts(&core);
    view().flex_1().child(shell_overlays_view(&core))
}

#[test]
fn core_surface_material_injects_contexts_services_and_shell_overlays() {
    TEST_MOUNTED.with(|flag| flag.set(false));
    TEST_CONTEXTS.with(|flag| flag.set(false));
    TEST_CORE.with(|slot| *slot.borrow_mut() = None);
    let _ = crate::bridge::core::MorinoCore::take_host_commands();

    let _app = crate::harness::Harness::new(
        &nsh_core::element::Root::new::<ShellHostProbe>(|| ()),
        400.0,
        300.0,
    );

    assert!(
        TEST_MOUNTED.with(|flag| flag.get()),
        "mount_shell_overlay must run"
    );
    assert!(
        TEST_CONTEXTS.with(|flag| flag.get()),
        "shell overlays must inherit Occlusion, MobileSurface, SettingsFeedback and ConnectHostTrigger"
    );

    let core = TEST_CORE
        .with(|slot| slot.borrow().clone())
        .expect("test core initialized");
    let host_commands = {
        let mut frame = core.surface.frame.borrow_mut();
        let state = frame.state_mut();
        assert!(
            state
                .services()
                .services
                .service::<AddMenuService>()
                .is_some()
        );
        assert!(
            state
                .services()
                .services
                .service::<TabMenuService>()
                .is_some()
        );
        state.drain_host_commands()
    };

    let queued = crate::bridge::core::MorinoCore::take_host_commands();
    assert!(
        queued
            .iter()
            .any(|cmd| cmd.action == morino_plugin_sdk::contracts::ActionKind::RequestManageHosts),
        "ConnectHostTrigger should route RequestManageHosts through take_host_commands"
    );
    assert!(
        host_commands
            .iter()
            .any(|cmd| matches!(cmd, HostCommand::ShowToast { .. })),
        "SettingsFeedback should route ShowToast through FrameState command sink"
    );
    TEST_CORE.with(|slot| *slot.borrow_mut() = None);
}

fn connected_files_model() -> morino_ui_files::view::FilesModel {
    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;
    use morino_ui_files::{
        DirectoryEntry, FilesTreeModel,
        browser::{FilesScope, FilesView},
        view::FilesModel,
    };

    let scope = FilesScope {
        workspace: WorkspaceKey {
            backend: BackendId::parse("files-panel-test").unwrap(),
            workspace: WorkspaceId::new(),
        },
        request: 1,
        incarnation: 1,
    };
    let mut tree = FilesTreeModel::new(scope.workspace.workspace.clone(), "root", []);
    let load = tree.begin_root_load().unwrap();
    tree.apply_loaded(
        &load,
        vec![
            DirectoryEntry {
                name: "src".into(),
                relative_path: "src".into(),
                is_directory: true,
                is_symlink: false,
                size: None,
                modified: None,
            },
            DirectoryEntry {
                name: "README.md".into(),
                relative_path: "README.md".into(),
                is_directory: false,
                is_symlink: false,
                size: Some(42),
                modified: None,
            },
        ],
    )
    .unwrap();
    let mut files = FilesView::default();
    files.scope = Some(scope.clone());
    files.tree = tree.projection();
    FilesModel {
        request: 1,
        connected: true,
        selected: Some(scope.workspace),
        files,
        active_file: None,
        composing: false,
    }
}

struct FilesDrawerTestProvider {
    saw_occlusion: Rc<Cell<bool>>,
    opened: Rc<std::cell::RefCell<Vec<String>>>,
    mount_count: Rc<Cell<usize>>,
}

impl PanelProvider for FilesDrawerTestProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(
            morino_ui_files::surface::FILES_DRAWER_KIND,
            SurfaceSlot::RightDrawer,
            MountMode::Inline,
        )
        .with_drawer(morino_ui_surface::plugin::DrawerSpec::new(
            morino_ui_files::surface::FILES_DRAWER_KIND,
            morino_i18n::message::MessageId::WorkspacePanelOptions,
            "files",
            10,
        ))
    }

    fn instantiate(&self, _resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        struct Instance {
            host: HostBridge,
            saw_occlusion: Rc<Cell<bool>>,
            opened: Rc<std::cell::RefCell<Vec<String>>>,
            mount_count: Rc<Cell<usize>>,
        }
        impl PanelInstance for Instance {
            fn mount(&self) -> AnyElement {
                self.mount_count.set(self.mount_count.get() + 1);
                self.saw_occlusion.set(use_context::<Occlusion>().is_some());
                let model = Prop::new(connected_files_model());
                let opened = self.opened.clone();
                let open = Rc::new(
                    move |_scope, file: morino_domain::workspace::WorkspaceFileId| {
                        opened
                            .borrow_mut()
                            .push(file.as_path().display().to_string());
                        Ok(())
                    },
                );
                let submit = Rc::new(|_intent| Ok(()));
                let create = Rc::new(|_target, _trigger| Ok(()));
                let visible = computed(|| true);
                morino_ui_files::view::files::files_panel(
                    model,
                    submit,
                    open,
                    create,
                    visible,
                    self.host.snapshot.locale,
                )
                .into_element()
            }
        }
        Box::new(Instance {
            host,
            saw_occlusion: Rc::clone(&self.saw_occlusion),
            opened: Rc::clone(&self.opened),
            mount_count: Rc::clone(&self.mount_count),
        })
    }
}

#[component]
fn FilesDrawerProbe() -> impl IntoElement {
    let saw_occlusion = Rc::new(Cell::new(false));
    let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
    let mount_count = Rc::new(Cell::new(0));
    let core = test_core(Rc::new(FilesDrawerTestProvider {
        saw_occlusion: Rc::clone(&saw_occlusion),
        opened: Rc::clone(&opened),
        mount_count: Rc::clone(&mount_count),
    }));
    {
        let mut frame = core.surface.frame.borrow_mut();
        frame
            .state_mut()
            .show_drawer(morino_ui_files::surface::FILES_DRAWER_KIND)
            .unwrap();
    }
    TEST_CORE.with(|slot| *slot.borrow_mut() = Some(core.clone()));
    TEST_CONTEXTS.with(|flag| flag.set(false));
    FILES_PROBE_STATE.with(|slot| {
        *slot.borrow_mut() = Some((saw_occlusion, opened, mount_count));
    });
    install_shell_contexts(&core);
    let occlusion = core.ensure_occlusion();
    let sync_core = core.clone();
    crate::core::client::ClientCore::set_current_for_test(Some(core.clone()));
    view()
        .flex_1()
        .w_full()
        .h_full()
        .child(core_panel_host_view(
            Prop::new(SharedString::from(
                morino_ui_files::surface::FILES_DRAWER_KIND,
            )),
            Prop::new(SharedString::from("drawer")),
        ))
        .child(
            style::action()
                .label("Sync modal occlusion")
                .on_press(move || sync_core.sync_modal_occlusion()),
        )
        .child(text(move || {
            format!("modal-blocked:{}", occlusion.blocked())
        }))
        .child(shell_overlays_view(&core))
}

type FilesProbeState = (
    Rc<Cell<bool>>,
    Rc<std::cell::RefCell<Vec<String>>>,
    Rc<Cell<usize>>,
);

thread_local! {
    static FILES_PROBE_STATE: std::cell::RefCell<Option<FilesProbeState>> =
        const { std::cell::RefCell::new(None) };
}

#[test]
fn files_drawer_context_menu_works_under_core_panel_host() {
    use nsh_core::clipboard::ClipboardBackend;

    let clipboard = std::sync::Arc::new(nsh_core::clipboard::MemoryClipboard::default());
    let mut app = crate::harness::Harness::new(
        &nsh_core::element::Root::new::<FilesDrawerProbe>(|| ()),
        400.0,
        600.0,
    );
    app.core.set_clipboard(Some(clipboard.clone()));
    let (saw_occlusion, opened, mount_count) = FILES_PROBE_STATE
        .with(|slot| slot.borrow().clone())
        .expect("files probe state");
    assert!(
        saw_occlusion.get(),
        "FilesDrawerInstance::mount must see Occlusion context under CorePanelHost"
    );
    assert_eq!(mount_count.get(), 1, "initial drawer mount count");

    // A true `modal:*` reason MUST block the shared Rust Occlusion handle
    // once `CoreSurfacePump` (here driven by the Sync button) ticks.
    crate::bridge::occlusion::MorinoOcclusion::clear_reasons();
    app.press("Sync modal occlusion");
    assert!(
        app.texts.values().any(|t| t == "modal-blocked:false"),
        "unblocked before modal lease"
    );
    crate::bridge::occlusion::MorinoOcclusion::acquire("modal:test".to_owned());
    app.press("Sync modal occlusion");
    assert!(
        app.texts.values().any(|t| t == "modal-blocked:true"),
        "modal:* lease blocks shared Occlusion"
    );
    crate::bridge::occlusion::MorinoOcclusion::release("modal:test".to_owned());
    app.press("Sync modal occlusion");
    assert!(
        app.texts.values().any(|t| t == "modal-blocked:false"),
        "releasing modal:* unblocks Occlusion"
    );

    // Trigger right-click context menu on the `src` directory row.
    // An active `overlay-drawer` lease must NOT block the drawer's own context menu.
    crate::bridge::occlusion::MorinoOcclusion::acquire("overlay-drawer".to_owned());
    app.press("Sync modal occlusion");
    assert!(
        app.texts.values().any(|t| t == "modal-blocked:false"),
        "overlay-drawer lease must not block shared Occlusion"
    );
    app.context_menu("Toggle directory src");
    let copy_rel = *app
        .labels
        .get("Copy relative path")
        .expect("Copy relative path menu item must be mounted");
    assert!(
        !app.disabled.get(&copy_rel).copied().unwrap_or(true),
        "Copy relative path must be enabled when Occlusion witness succeeds"
    );
    app.press("Copy relative path");
    assert_eq!(clipboard.text().as_deref(), Some("src"));
    assert!(opened.borrow().is_empty());
    crate::bridge::occlusion::MorinoOcclusion::clear_reasons();

    TEST_CORE.with(|slot| *slot.borrow_mut() = None);
    FILES_PROBE_STATE.with(|slot| *slot.borrow_mut() = None);
    crate::core::client::ClientCore::set_current_for_test(None);
}

struct FocusBoundaryTestProvider {
    saw_panel_focus: Rc<Cell<bool>>,
    listener: Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>>,
}

impl PanelProvider for FocusBoundaryTestProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new("focus-test", SurfaceSlot::Tiling, MountMode::Inline)
    }

    fn instantiate(&self, _resource: ResourceKey, _host: HostBridge) -> Box<dyn PanelInstance> {
        let saw_panel_focus = Rc::clone(&self.saw_panel_focus);
        let listener = Rc::clone(&self.listener);
        struct Instance {
            saw_panel_focus: Rc<Cell<bool>>,
            listener: Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>>,
        }
        impl PanelInstance for Instance {
            fn mount(&self) -> AnyElement {
                self.saw_panel_focus.set(
                    morino_ui_kit::scope::from_scope::<morino_ui_surface::frame::PanelFocus>()
                        .is_some(),
                );
                *self.listener.borrow_mut() =
                    morino_ui_kit::scope::from_scope::<morino_ui_kit::native::FocusListener>()
                        .map(|listener| listener.0);
                view().into_element()
            }
        }
        Box::new(Instance {
            saw_panel_focus,
            listener,
        })
    }
}

type FocusProbeState = (
    Rc<Cell<bool>>,
    Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>>,
    ResourceKey,
);

thread_local! {
    static FOCUS_PROBE_STATE: std::cell::RefCell<Option<FocusProbeState>> =
        const { std::cell::RefCell::new(None) };
}

#[component]
fn TilingFocusProbe() -> impl IntoElement {
    let saw_panel_focus = Rc::new(Cell::new(false));
    let listener = Rc::new(std::cell::RefCell::new(None));
    let core = test_core(Rc::new(FocusBoundaryTestProvider {
        saw_panel_focus: Rc::clone(&saw_panel_focus),
        listener: Rc::clone(&listener),
    }));
    let resource = ResourceKey::new("focus-test", "one");
    {
        let mut frame = core.surface.frame.borrow_mut();
        frame
            .state_mut()
            .open_panel(
                SurfaceSlot::Tiling,
                resource.clone(),
                morino_ui_surface::plugin::PlacementHint::ActivePane,
            )
            .unwrap();
    }
    TEST_CORE.with(|slot| *slot.borrow_mut() = Some(core.clone()));
    FOCUS_PROBE_STATE.with(|slot| {
        *slot.borrow_mut() = Some((saw_panel_focus, Rc::clone(&listener), resource));
    });
    install_shell_contexts(&core);
    let trigger_listener = listener;
    crate::core::client::ClientCore::set_current_for_test(Some(core));
    view()
        .flex_1()
        .child(core_panel_host_view(
            Prop::new(SharedString::from("focus-test")),
            Prop::new(SharedString::from("one")),
        ))
        .child(
            style::action()
                .label("Trigger native focus")
                .on_press(move || {
                    if let Some(cb) = trigger_listener.borrow().clone() {
                        cb();
                    }
                }),
        )
}

#[test]
fn tiling_panel_host_wraps_focus_boundary_and_emits_content_focus() {
    let mut app = crate::harness::Harness::new(
        &nsh_core::element::Root::new::<TilingFocusProbe>(|| ()),
        400.0,
        300.0,
    );
    let (saw_panel_focus, listener, resource) = FOCUS_PROBE_STATE
        .with(|slot| slot.borrow().clone())
        .expect("focus probe state");
    let core = TEST_CORE
        .with(|slot| slot.borrow().clone())
        .expect("test core");
    assert!(
        saw_panel_focus.get(),
        "tiling panel mounted by CorePanelHost must receive PanelFocus"
    );
    assert!(
        listener.borrow().is_some(),
        "tiling panel must receive native focus listener"
    );
    app.press("Trigger native focus");
    let commands = core
        .surface
        .frame
        .borrow_mut()
        .state_mut()
        .drain_host_commands();
    assert!(
        commands.iter().any(|cmd| matches!(
            cmd,
            HostCommand::ContentFocus(target) if target == &resource
        )),
        "native focus listener must emit HostCommand::ContentFocus"
    );
    TEST_CORE.with(|slot| *slot.borrow_mut() = None);
    FOCUS_PROBE_STATE.with(|slot| *slot.borrow_mut() = None);
    crate::core::client::ClientCore::set_current_for_test(None);
}

#[test]
fn main_page_navigation_on_select_dismisses_overlay_sidebar_when_compact() {
    crate::core::client::with_headless_runtime(|| {
        let _ = crate::bridge::core::MorinoCore::take_host_commands();
        let core = test_core(Rc::new(OverlayTestProvider {
            mounted: Rc::new(Cell::new(false)),
            saw_contexts: Rc::new(Cell::new(false)),
        }));
        let on_select = main_page_navigation_on_select(&core);
        core.host_ui.compact_override.set(Some(false));
        on_select();
        assert!(
            crate::bridge::core::MorinoCore::take_host_commands().is_empty(),
            "desktop docked sidebar must not be dismissed on category select"
        );
        core.host_ui.compact_override.set(Some(true));
        on_select();
        let queued = crate::bridge::core::MorinoCore::take_host_commands();
        assert!(
            queued.iter().any(|cmd| {
                cmd.action == morino_plugin_sdk::contracts::ActionKind::SetSidebarOpen
                    && cmd.payload_json.contains("\"open\":false")
            }),
            "compact overlay sidebar must close on category select"
        );
    });
}

fn test_core_with_settings(
    provider: Rc<dyn PanelProvider>,
    settings: morino_ui_settings::view::panel::SettingsPanel,
) -> Rc<ClientCore> {
    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::I18n;
    use morino_plugin_sdk::RustPluginRegistry;
    use morino_ui_core::runtime::scope::SurfaceUpdates;
    use morino_ui_surface::{
        frame::{FrameServices, FrameState},
        plugin::{HostSnapshot, PluginRegistry},
    };
    use morino_ui_workspace::snapshot::Snapshot;
    use std::cell::RefCell;

    let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
    let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
    let host_ui = crate::core::client::HostUiSignals::new_headless();
    let mut registry = PluginRegistry::new();
    registry
        .register_provider(provider)
        .expect("unique test provider");
    let mut snapshot = HostSnapshot::new(locale);
    snapshot.compact = host_ui.compact;
    snapshot.single_pane = host_ui.single_pane;
    snapshot.keyboard_visible = host_ui.keyboard_visible;
    snapshot.window_foreground = computed(move || host_ui.window_foreground.get());
    let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
        registry,
        snapshot,
        FrameServices::default(),
        [0.0; 4],
    ))));
    let initial = Snapshot::connecting(1);
    Rc::new(ClientCore {
        link: crate::core::client::ClientLink::new(signal(initial.clone()), initial, None),
        surface: Rc::new(crate::core::surface::SurfaceCore::new(
            frame,
            locale_cell.clone(),
        )),
        updates: Rc::new(SurfaceUpdates::default()),
        locale_cell,
        settings: Some(settings),
        updates_service: None,
        presentation: None,
        syntax: None,
        rust_plugins: RustPluginRegistry::default(),
        host_ui,
        drag: crate::platform::host::Drag::headless(),
        activity_mode: signal("foregroundActive".to_owned()),
        occlusion: RefCell::new(None),
        modal_lease: RefCell::new(None),
        startup_effects_installed: std::cell::Cell::new(false),
        _power_guard: RefCell::new(None),
        bridge: crate::core::client::BridgeState::default(),
        headless: true,
    })
}

thread_local! {
    static SETTINGS_PANEL_PROBE: std::cell::RefCell<
        Option<morino_ui_settings::view::panel::SettingsPanel>
    > = const { std::cell::RefCell::new(None) };
}

#[component]
fn SettingsPanelHostProbe() -> impl IntoElement {
    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::{I18n, message::UiValue};
    use morino_ui_surface::plugin::PluginRegistry;
    use std::cell::RefCell;

    let catalog = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
    let panel = morino_ui_settings::view::panel::SettingsPanel::new(Err("fixture".into()))
        .with_app_version("0.1.0-test");
    panel.set_copy(Rc::new(move |id, args| {
        let mut i18n = catalog.borrow_mut();
        let args = args
            .iter()
            .map(|(k, v)| (*k, UiValue::Text(v.clone())))
            .collect::<Vec<_>>();
        i18n.tr_ref(id, &args)
    }));
    let mut registry = PluginRegistry::new();
    registry
        .install(&morino_ui_settings::surface::SettingsPlugin::new(
            panel.clone(),
        ))
        .unwrap();
    let provider = registry
        .provider(morino_ui_settings::surface::SETTINGS_KIND)
        .unwrap()
        .clone();
    let core = test_core_with_settings(provider, panel.clone());
    {
        let mut frame = core.surface.frame.borrow_mut();
        frame
            .state_mut()
            .open_panel(
                SurfaceSlot::MainPage,
                ResourceKey::new(morino_ui_settings::surface::SETTINGS_KIND, "main"),
                morino_ui_surface::plugin::PlacementHint::ActivePane,
            )
            .unwrap();
    }
    TEST_CORE.with(|slot| *slot.borrow_mut() = Some(core.clone()));
    SETTINGS_PANEL_PROBE.with(|slot| *slot.borrow_mut() = Some(panel));
    install_shell_contexts(&core);
    crate::core::client::ClientCore::set_current_for_test(Some(core));
    view()
        .flex_1()
        .w_full()
        .h_full()
        .child(core_panel_host_view(
            Prop::new(SharedString::from(
                morino_ui_settings::surface::SETTINGS_KIND,
            )),
            Prop::new(SharedString::from("main")),
        ))
}

#[test]
fn settings_intensity_popover_stays_open_under_core_panel_host_on_preset_and_drag() {
    use morino_domain::settings::appearance::ThemePreset;
    use nsh_core::{
        EventKind, EventPayload, MountItem, NodeId, PointerType, ROOT_ID, TouchEvent, TouchPhase,
        TouchPoint, geometry::point,
    };

    let mut app = crate::harness::Harness::new(
        &nsh_core::element::Root::new::<SettingsPanelHostProbe>(|| ()),
        960.0,
        720.0,
    );
    let panel = SETTINGS_PANEL_PROBE
        .with(|slot| slot.borrow().clone())
        .expect("settings panel probe");
    let mut ids = app.ids.clone();
    let mut overlay_id = None;
    let mut removed = std::collections::HashSet::new();
    let pump = |app: &mut crate::harness::Harness,
                ids: &mut std::collections::HashMap<String, NodeId>,
                overlay_id: &mut Option<NodeId>,
                removed: &mut std::collections::HashSet<NodeId>| {
        for _ in 0..12 {
            let mut events = Vec::new();
            app.core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        app.core.component_layout(host, id, &listener, frame);
                    }
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        app.core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            app.core.run_component_tasks();
            let Some(batch) = app.core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::Events { id, events }
                        if id != ROOT_ID && events.contains(EventKind::PressOutside) =>
                    {
                        *overlay_id = Some(id);
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(test_id) = props.test_id {
                            removed.remove(&id);
                            ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::Remove { id } => {
                        removed.insert(id);
                    }
                    _ => {}
                }
            }
        }
    };
    pump(&mut app, &mut ids, &mut overlay_id, &mut removed);

    let violet = ids["settings-theme-preset-violet"];
    assert!(
        app.core
            .component_event(violet, EventKind::Press, &EventPayload::None)
    );
    pump(&mut app, &mut ids, &mut overlay_id, &mut removed);

    assert_eq!(
        panel.preference_snapshot().theme_preset,
        ThemePreset::Violet
    );
    let popover = ids["settings-theme-intensity-popover"];
    let track = ids["settings-theme-intensity-track"];
    let overlay = overlay_id.expect("popover overlay node created");
    assert!(
        !removed.contains(&popover),
        "preset change must not close intensity popover"
    );

    let bounds = app.core.measure(track).expect("track measured");
    let start_x = bounds.frame.size.width.0 * 0.5;
    let end_x = bounds.frame.size.width.0 - 18.0;
    let mid_y = bounds.frame.size.height.0 * 0.5;
    let touch = |phase, x, timestamp| {
        EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp,
            points: vec![TouchPoint {
                id: 1,
                target: track,
                path: if phase == TouchPhase::Start {
                    vec![track, overlay, ROOT_ID]
                } else {
                    Vec::new()
                },
                page: point(bounds.page.x + px(x), bounds.page.y + px(mid_y)),
                location: point(px(x), px(mid_y)),
                changed: true,
                pointer_type: PointerType::Mouse,
                pressure: TouchPoint::default_pressure(phase, true),
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
            modifiers: Default::default(),
            activated: None,
        }))
    };
    app.core.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, start_x, 10.0),
    );
    pump(&mut app, &mut ids, &mut overlay_id, &mut removed);
    app.core.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Move, end_x, 26.0),
    );
    pump(&mut app, &mut ids, &mut overlay_id, &mut removed);
    app.core.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::End, end_x, 42.0),
    );
    pump(&mut app, &mut ids, &mut overlay_id, &mut removed);

    assert!(
        panel.preference_snapshot().theme_intensity.level() > 5,
        "drag must raise theme intensity"
    );
    assert!(
        !removed.contains(&popover),
        "dragging ruler under CorePanelHost must keep intensity popover open"
    );
    TEST_CORE.with(|slot| *slot.borrow_mut() = None);
    SETTINGS_PANEL_PROBE.with(|slot| *slot.borrow_mut() = None);
    crate::core::client::ClientCore::set_current_for_test(None);
}
