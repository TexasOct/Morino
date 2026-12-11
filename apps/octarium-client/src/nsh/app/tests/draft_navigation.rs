//! Actual retained shell wrappers and sidebar action after the compact-drawer merge.
use super::*;
use crate::nsh::window::feature_states;

#[component]
fn DraftNavigationFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    state.model.update(|model| {
        model.selected = Some(octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("draft-navigation").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        });
    });
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let measure = layout.clone();
    let seed_hosts = state.model;
    let drawer = layout.navigation_overlay_open;
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    let settings_open = signal(false);
    let page = state.page;
    let composing = feature_states().files().window().composing;
    let inspector = signal(0.0);
    view()
        .w_full()
        .h_full()
        .on_layout(move |bounds: &Bounds<Points>| measure.measured(bounds))
        .child(
            nsh_base::button()
                .accessibility_label("Show navigation")
                .on_press(move || drawer.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Seed two hosts")
                .on_press(move || seed_hosts.update(seed_draft_hosts)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Disconnect local draft host")
                .on_press(move || {
                    seed_hosts.update(|model| {
                        model.daemons[0].connected = false;
                        model.registry_service = None;
                        model.registry_request = None;
                    });
                }),
        )
        .child({
            let state = state.clone();
            nsh_base::button()
                .accessibility_label("Open draft fixture")
                .on_press(move || {
                    if state.open_draft(None) {
                        drawer.set(false);
                        // The synthetic inspector slot is only present during handoff.
                        inspector.set(0.0);
                    }
                })
        })
        .child({
            let state = state.clone();
            nsh_base::button()
                .accessibility_label("Open stale remote project")
                .on_press(move || {
                    let captured = state.model.with_untracked(|model| {
                        let remote = &model.daemons[1];
                        (
                            model.request,
                            remote.service.clone().unwrap(),
                            remote.projects[0].id.clone(),
                        )
                    });
                    // The same backend and project are present, but from a new service.
                    state
                        .model
                        .update(|model| model.daemons[1].service.as_mut().unwrap().epoch += 1);
                    if state.open_draft(Some(captured)) {
                        drawer.set(false);
                    }
                })
        })
        .child(
            nsh_base::button()
                .accessibility_label("Show workspace")
                .on_press(move || page.set(crate::nsh::window::Page::Workspace)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Show settings")
                .on_press(move || settings_open.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Hide settings")
                .on_press(move || settings_open.set(false)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Pin native input")
                .on_press(move || composing.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Unpin native input")
                .on_press(move || composing.set(false)),
        )
        .child({
            let state = state.clone();
            nsh_base::button()
                .accessibility_label("Start first send fixture")
                .on_press(move || {
                    state.fixture_start_first_send_dock(Default::default(), !reduce_motion())
                })
        })
        .child({
            let state = state.clone();
            nsh_base::button()
                .accessibility_label("Poll first send fixture")
                .on_press(move || state.fixture_poll_first_send_dock())
        })
        .child(
            nsh_base::button()
                .accessibility_label("Resize docked inspector fixture")
                .on_press(move || inspector.set(300.0)),
        )
        .child(
            view()
                .optional_label(Some("Navigation is open".into()))
                .h(px(1.0))
                .style_when(move || !drawer.get(), |s| s.hidden()),
        )
        .child(
            view()
                .relative()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(sidebar::navigation(
                    state.clone(),
                    layout.clone(),
                    settings_open,
                    copy.read_only(),
                ))
                .child(
                    workspace_area(
                        &layout,
                        crate::nsh::ui::pages::workspace::workspace_visible(&state, settings_open),
                    )
                    .optional_label(Some("Retained workspace".into())),
                )
                .child(
                    draft_area(&state, settings_open)
                        .optional_label(Some("Retained draft".into()))
                        .flex_row()
                        .child(crate::nsh::ui::pages::workspace_draft::page(
                            state,
                            copy.read_only(),
                            computed(|| None),
                            layout.inset,
                        ))
                        .child(view().flex_none().w(move || px(inspector.get()))),
                ),
        )
}

fn seed_draft_hosts(window: &mut crate::nsh::window::model::Model) {
    use crate::nsh::window::model::{DaemonEndpointSummary, DaemonRow, ProjectRow};
    use octarium_api::{BackendId, ServiceId};
    use octarium_domain::workspace::ProjectId;
    use std::path::Path;

    let project = |title: &str, root: &str| ProjectRow {
        id: ProjectId::from_persisted_path(Path::new(root)).unwrap(),
        title: title.into(),
        archived: false,
        version: None,
    };
    let host = |name: &str, primary, epoch, projects| {
        let backend = BackendId::parse(name).unwrap();
        DaemonRow {
            id: None,
            key: name.into(),
            label: name.into(),
            primary,
            endpoint: if primary {
                DaemonEndpointSummary::Unix {
                    socket: "/fixture.sock".into(),
                }
            } else {
                DaemonEndpointSummary::Remote {
                    host: name.into(),
                    port: 6767,
                }
            },
            service: Some(ServiceId {
                backend: backend.clone(),
                epoch,
            }),
            hostname: None,
            verified_backend: Some(backend),
            connecting: false,
            connected: true,
            connect_supported: true,
            member_feed: Default::default(),
            link_health: None,
            reconnect: Default::default(),
            error: None,
            registry_version: None,
            projects,
            workspaces: vec![],
        }
    };
    let local = host(
        "local-fixture",
        true,
        5,
        vec![project("Local source", "/src/shared")],
    );
    let remote = host(
        "remote-fixture",
        false,
        7,
        vec![
            project("Remote source", "/src/shared"),
            project("Tools", "/src/build-tools"),
        ],
    );
    window.connected = true;
    window.registry_request = Some(window.request);
    window.registry_service = local.service.clone();
    window.projects = local.projects.clone();
    window.workspaces = vec![crate::nsh::window::model::WorkspaceRow {
        key: octarium_api::WorkspaceKey {
            backend: local.service.as_ref().unwrap().backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        },
        title: "Local source workspace".into(),
        project: "/src/shared".into(),
        checkout: None,
        project_id: local.projects[0].id.clone(),
        naming: None,
    }];
    window.daemons = vec![local, remote];
}

#[test]
fn stale_project_action_does_not_open_the_draft_on_another_host() {
    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 1000.0, 900.0);
    ui.press("Seed two hosts");
    assert_eq!(width(&ui, "Retained draft"), 0.0);
    ui.press("Open stale remote project");
    assert_eq!(width(&ui, "Retained draft"), 0.0);
    open_draft(&mut ui);
    assert!(width(&ui, "Retained draft") > 0.0);
}

#[test]
fn draft_host_switch_scopes_project_search_and_keeps_the_editor_mounted() {
    use nsh_core::{EventKind, EventPayload};

    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 1000.0, 900.0);
    ui.press("Seed two hosts");
    open_draft(&mut ui);
    let editor = draft_editor_id(&ui);
    ui.press("Host");
    assert!(ui.menu_items().contains("remote-fixture"));
    ui.press("remote-fixture");
    ui.press("Project");
    assert!(ui.menu_items().contains("Remote source"));
    assert!(!ui.menu_items().contains("Local source"));
    let search = ui.labels["Search projects"];
    ui.core.input_changed(search, "build-tools", 1);
    ui.core.component_event(
        search,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "build-tools".into(),
            count: 1,
        },
    );
    ui.settle();
    assert!(ui.menu_items().contains("Tools"));
    assert!(!ui.menu_items().contains("Remote source"));
    assert!(ui.menu_items().contains("Add project"));
    ui.press("Tools");
    assert_eq!(draft_editor_id(&ui), editor);
}

#[test]
fn draft_worktree_intent_survives_lease_loss_until_folder_is_explicitly_changed() {
    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 1000.0, 900.0);
    ui.press("Seed two hosts");
    open_draft(&mut ui);
    assert!(!ui.texts.values().any(|text| text == "Prepare worktree"));

    assert_eq!(height(&ui, "Host"), height(&ui, "Checkout folder"));
    ui.press("Checkout folder");
    assert!(
        ui.menu_items()
            .contains("Project folder (current checkout)")
    );
    ui.press("Isolated worktree");
    let visible_branch = |ui: &MenuHarness| {
        ui.labels
            .get("Base branch")
            .and_then(|id| ui.core.measure(*id))
            .is_some_and(|bounds| bounds.frame.size.width.0 > 0.0)
    };
    assert!(visible_branch(&ui));
    assert!(!ui.texts.values().any(|text| text == "Prepare worktree"));
    assert_eq!(height(&ui, "Host"), height(&ui, "Base branch"));
    // Closing the menu or losing the lease does not switch to the original folder.
    ui.press("Checkout folder");
    ui.key("Escape");
    assert!(visible_branch(&ui));
    ui.press("Disconnect local draft host");
    assert!(visible_branch(&ui));
    ui.press("Checkout folder");
    ui.press("Project folder (current checkout)");
    assert!(!visible_branch(&ui));
    ui.press("Seed two hosts");
    ui.press("Checkout folder");
    ui.press("Isolated worktree");
    ui.press("Host");
    ui.press("remote-fixture");
    assert!(!visible_branch(&ui));
}

fn open_draft(ui: &mut MenuHarness) {
    ui.press("Open draft fixture");
}

fn height(ui: &MenuHarness, label: &str) -> f32 {
    ui.core
        .measure(ui.labels[label])
        .unwrap()
        .frame
        .size
        .height
        .0
}

fn width(ui: &MenuHarness, label: &str) -> f32 {
    ui.core
        .measure(ui.labels[label])
        .unwrap()
        .frame
        .size
        .width
        .0
}

#[test]
fn retained_draft_wrapper_never_competes_with_workspace_or_settings() {
    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 1500.0, 900.0);
    let workspace = ui.labels["Retained workspace"];
    let draft = ui.labels["Retained draft"];
    assert!(width(&ui, "Retained workspace") > 900.0);
    assert_eq!(width(&ui, "Retained draft"), 0.0);
    open_draft(&mut ui);
    assert_eq!(width(&ui, "Retained workspace"), 0.0);
    assert!(width(&ui, "Retained draft") > 900.0);
    ui.press("Show settings");
    assert_eq!(width(&ui, "Retained workspace"), 0.0);
    assert_eq!(width(&ui, "Retained draft"), 0.0);
    ui.press("Hide settings");
    assert!(width(&ui, "Retained draft") > 900.0);
    ui.press("Show workspace");
    assert!(width(&ui, "Retained workspace") > 900.0);
    assert_eq!(width(&ui, "Retained draft"), 0.0);
    assert_eq!(ui.labels["Retained workspace"], workspace);
    assert_eq!(ui.labels["Retained draft"], draft);
}

#[test]
fn compact_new_workspace_opens_the_composer_without_a_connection() {
    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 500.0, 900.0);
    ui.press("Show navigation");
    assert!(
        ui.core
            .measure(ui.labels["Navigation is open"])
            .unwrap()
            .frame
            .size
            .height
            .0
            > 0.0
    );
    let label = octarium_i18n::I18n::new(SupportedLocale::EnUs)
        .tr(octarium_i18n::message::MessageId::WorkspaceDraftOpen, &[]);
    assert!(!ui.accessibility[&ui.labels[&label]].state.disabled);
    ui.press(&label);
    assert!(
        ui.core
            .measure(ui.labels["Navigation is open"])
            .unwrap()
            .frame
            .size
            .height
            .0
            == 0.0
    );
    assert!(width(&ui, "Retained draft") > 480.0);
    assert_eq!(width(&ui, "Retained workspace"), 0.0);
}

fn draft_editor_id(ui: &MenuHarness) -> nsh_core::NodeId {
    let ids: Vec<_> = ui
        .components
        .iter()
        .filter_map(|(&id, name)| (name == crate::nsh::native::composer::NAME).then_some(id))
        .collect();
    let [id] = ids[..] else {
        panic!("expected one retained draft editor")
    };
    id
}

#[test]
fn first_send_moves_the_retained_draft_editor_and_tracks_docked_width() {
    use crate::nsh::window::first_send::FIRST_SEND_DOCK_TIME;

    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 1160.0, 810.0);
    open_draft(&mut ui);
    let id = draft_editor_id(&ui);
    let frame = |ui: &MenuHarness| ui.core.measure(id).unwrap().page;
    let width = |ui: &MenuHarness| ui.core.measure(id).unwrap().frame.size.width.0;
    let start = frame(&ui);
    let start_width = width(&ui);
    ui.press("Start first send fixture");
    assert!((frame(&ui).y.0 - start.y.0).abs() < 1.0);

    clock.advance_to(clock.now() + FIRST_SEND_DOCK_TIME / 2);
    ui.press("Poll first send fixture");
    let middle = frame(&ui);
    assert!(middle.y.0 > start.y.0 + 20.0, "{start:?} → {middle:?}");
    ui.press("Resize docked inspector fixture");
    assert!(width(&ui) < start_width - 20.0);

    clock.advance_to(clock.now() + FIRST_SEND_DOCK_TIME / 2);
    ui.press("Poll first send fixture");
    let docked = frame(&ui);
    assert!(docked.y.0 > middle.y.0, "{middle:?} → {docked:?}");
    assert_eq!(draft_editor_id(&ui), id);
    assert!(!ui.updates.contains(&(id, "delete")));
    clock.advance_to(clock.now() + std::time::Duration::from_secs(2));
    ui.press("Poll first send fixture");
    assert_eq!(frame(&ui), docked, "wait for delivery in place");

    open_draft(&mut ui);
    assert!((frame(&ui).y.0 - start.y.0).abs() < 1.0);
    assert_eq!(draft_editor_id(&ui), id);
}

#[test]
fn first_send_uses_the_docked_layout_immediately_with_reduce_motion() {
    let mut ui =
        MenuHarness::without_motion(&Root::new::<DraftNavigationFixture>(|| ()), 500.0, 900.0);
    open_draft(&mut ui);
    let id = draft_editor_id(&ui);
    let y = |ui: &MenuHarness| ui.core.measure(id).unwrap().page.y.0;
    let centered = y(&ui);
    ui.press("Start first send fixture");
    let docked = y(&ui);
    assert!(docked > centered + 100.0, "{centered} → {docked}");
    ui.press("Poll first send fixture");
    assert_eq!(y(&ui), docked);
    assert_eq!(draft_editor_id(&ui), id);
}

#[component]
fn FirstSendShellFixture() -> impl IntoElement {
    use crate::nsh::window::{
        Page,
        model::Status,
        tests::session_hosts::{add_fixture_row, fixture_key},
    };
    use octarium_ui_settings::view::panel::SettingsPanel;

    nsh_core::element::set_tokens(style::tokens());
    let state = ViewState::fixture_unavailable();
    state.page.set(Page::LocalDraft);
    let layout = Layout::new(&state, &Pane::new(&state));
    super::super::bindings::install_escape(&state, &layout);
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    )
    .read_only();
    state.attach_copy(copy);
    super::super::feedback::install(&state);
    let key = fixture_key("first-send-shell");
    let receipt = octarium_ui_sessions::controller::creation::FirstPromptReceipt::default();
    let observe = state.clone();
    let create = state.clone();
    let start = state.clone();
    let finish = state.clone();
    view()
        .w_full()
        .h_full()
        .flex_col()
        .child(
            view()
                .optional_label(Some("Send draft fixture".into()))
                .on_press({
                    let receipt = receipt.clone();
                    move || start.fixture_start_first_send_dock(receipt.clone(), !reduce_motion())
                }),
        )
        .child(
            view()
                .optional_label(Some("Observe destination fixture".into()))
                .on_press({
                    let key = key.clone();
                    let receipt = receipt.clone();
                    move || {
                        batch(|| {
                            observe.model.update(|m| {
                                m.status = Status::Observing;
                                m.selected = Some(key.workspace.clone());
                                m.service = Some(octarium_api::ServiceId {
                                    backend: key.workspace.backend.clone(),
                                    epoch: 1,
                                });
                            });
                            observe.fixture_first_send_observed(&receipt);
                        })
                    }
                }),
        )
        .child(
            view()
                .optional_label(Some("Create destination tab fixture".into()))
                .on_press(move || {
                    batch(|| {
                        add_fixture_row(&create, &key);
                        create.fixture_first_send_created(key.clone());
                    })
                }),
        )
        .child(
            view()
                .optional_label(Some("Complete handoff fixture".into()))
                .on_press(move || finish.fixture_complete_first_send(&receipt)),
        )
        .child(super::super::surfaces::mount(
            state,
            layout,
            SettingsPanel::new(Err("isolated first-send fixture".into())),
            copy,
            None,
            crate::nsh::ui::shell::material::Host::AppKit,
        ))
}

fn mounted_width(ui: &MenuHarness, id: nsh_core::NodeId) -> f32 {
    ui.core.measure(id).unwrap().frame.size.width.0
}

#[test]
fn first_send_shell_reveals_real_inspector_and_tab_before_the_reading() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut ui = MenuHarness::new(&Root::new::<FirstSendShellFixture>(|| ()), 1470.0, 890.0);
    let editor = draft_editor_id(&ui);
    let center = ui.test_ids["workspace-center-lane"];
    let initial = mounted_width(&ui, center);
    let inspector = ui.test_ids["workspace-inspector-slot"];
    let header = ui.test_ids["workspace-pane-header"];
    assert_eq!(mounted_width(&ui, inspector), 0.0);
    assert_eq!(mounted_width(&ui, header), 0.0);
    ui.press("Send draft fixture");
    ui.press("Observe destination fixture");
    assert_eq!(mounted_width(&ui, inspector), 0.0);
    clock.advance_to(clock.now() + std::time::Duration::from_millis(80));
    ui.settle();
    let partial = mounted_width(&ui, inspector);
    assert!(
        partial > 0.0,
        "the actual Inspector is expanding: {partial}"
    );
    assert!((initial - mounted_width(&ui, center) - partial).abs() < 1.0);
    assert_eq!(mounted_width(&ui, header), 0.0);

    ui.press("Create destination tab fixture");
    assert!(mounted_width(&ui, header) > 0.0);
    let add = ui.labels["New tab"];
    assert!(ui.accessibility[&add].state.disabled);
    assert!(mounted_width(&ui, editor) > 0.0);
    assert!(!ui.updates.contains(&(editor, "delete")));

    clock.advance_to(clock.now() + std::time::Duration::from_millis(300));
    ui.settle();
    let expanded = mounted_width(&ui, inspector);
    assert!(expanded > partial);
    // Reverse the live width, not the stored preference or the draft editor.
    ui.press("Hide tools panel");
    clock.advance_to(clock.now() + std::time::Duration::from_millis(80));
    ui.settle();
    let closing = mounted_width(&ui, inspector);
    assert!(closing > 0.0 && closing < expanded);
    clock.advance_to(clock.now() + std::time::Duration::from_millis(300));
    ui.settle();
    assert_eq!(mounted_width(&ui, inspector), 0.0);
    ui.press("Complete handoff fixture");
    assert_eq!(ui.test_ids["workspace-pane-header"], header);
    assert_eq!(ui.test_ids["workspace-inspector-slot"], inspector);
    assert_eq!(mounted_width(&ui, inspector), 0.0);
    assert!(!ui.accessibility[&add].state.disabled);
    assert_eq!(mounted_width(&ui, editor), 0.0);
}

#[test]
fn first_send_shell_snaps_the_docked_inspector_but_never_opens_a_compact_drawer() {
    let root = Root::new::<FirstSendShellFixture>(|| ());
    let mut desktop = MenuHarness::without_motion(&root, 1470.0, 890.0);
    desktop.press("Send draft fixture");
    desktop.press("Observe destination fixture");
    assert!(mounted_width(&desktop, desktop.test_ids["workspace-inspector-slot"]) > 200.0);

    let mut compact = MenuHarness::without_motion(&root, 500.0, 830.0);
    compact.press("Send draft fixture");
    compact.press("Observe destination fixture");
    compact.press("Create destination tab fixture");
    let inspector = compact.test_ids["workspace-inspector-drawer"];
    assert_eq!(compact.styles[&inspector].opacity, 0.0);
    assert!(mounted_width(&compact, compact.test_ids["workspace-pane-header"]) > 0.0);
}

#[test]
fn escape_dismisses_the_full_width_compact_navigation_and_restores_focus() {
    let root = Root::new::<FirstSendShellFixture>(|| ());
    let mut ui = MenuHarness::without_motion(&root, 420.0, 830.0);
    let trigger = ui.labels["Show sidebar"];
    ui.press("Show sidebar");
    assert!(!ui.test_ids.contains_key("compact-navigation-scrim"));
    assert!(ui.labels.contains_key("Hide sidebar"));
    ui.key("Escape");
    assert_eq!(ui.focused, Some(trigger));
    assert_eq!(ui.labels["Show sidebar"], trigger);
}

#[test]
fn compact_inspector_rises_from_the_bottom_and_scrim_restores_focus() {
    let root = Root::new::<FirstSendShellFixture>(|| ());
    let mut ui = MenuHarness::without_motion(&root, 420.0, 830.0);
    ui.press("Send draft fixture");
    ui.press("Observe destination fixture");
    ui.press("Create destination tab fixture");
    ui.press("Complete handoff fixture");
    let trigger = ui.labels["Show tools panel"];
    ui.press("Show tools panel");
    let scrim = ui.test_ids["compact-inspector-scrim"];
    let sheet = ui.test_ids["workspace-inspector-panel"];
    let scrim = ui.core.measure(scrim).unwrap();
    let panel = ui.core.measure(sheet).unwrap();
    let drawer = ui.test_ids["workspace-inspector-drawer"];
    let drawer_bounds = ui.core.measure(drawer).unwrap();
    let height = scrim.frame.size.height.0;
    assert!(height > 500.0);
    assert!((panel.frame.size.height.0 - height * dimension::COMPACT_SHEET_HEIGHT).abs() < 1.0);
    assert_eq!(drawer_bounds.frame.size, panel.frame.size);
    assert!((panel.page.y.0 + panel.frame.size.height.0 - scrim.page.y.0 - height).abs() < 1.0);
    let id = ui.test_ids["compact-inspector-scrim"];
    assert!(ui.core.component_event(
        id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    ui.settle();
    assert_eq!(ui.styles[&drawer].opacity, 0.0);
    assert_eq!(ui.focused, Some(trigger));
}

#[test]
fn compact_keyboard_inset_replaces_the_safe_bottom_without_remounting_the_editor() {
    use nsh_core::element::Environment;
    let root = Root::new::<FirstSendShellFixture>(|| ());
    for (width, expected_lift) in [(420.0, 266.0), (1200.0, 0.0)] {
        let size = Size::new(Points(width), Points(830.0));
        let mut ui = MenuHarness::without_motion(&root, width, size.height.0);
        let editor = draft_editor_id(&ui);
        let environment = |keyboard_height| Environment {
            window: size,
            safe_area: nsh_core::EdgeInsets {
                bottom: Points(34.0),
                ..Default::default()
            },
            keyboard_height: Points(keyboard_height),
            reduce_motion: true,
            ..Default::default()
        };
        ui.core.set_environment(environment(0.0));
        ui.settle();
        let center = ui.test_ids["workspace-center-lane"];
        let height = |ui: &MenuHarness| ui.core.measure(center).unwrap().frame.size.height.0;
        let before = height(&ui);
        ui.core.set_environment(environment(300.0));
        ui.settle();
        assert!((before - height(&ui) - expected_lift).abs() < 0.2);
        assert_eq!(draft_editor_id(&ui), editor);
        ui.core.set_environment(environment(0.0));
        ui.settle();
        assert!((before - height(&ui)).abs() < 0.2);
    }
}

#[test]
fn actual_draft_editor_pins_navigation_until_ime_commit_and_stays_mounted() {
    use crate::nsh::native::composer as macos;
    use nsh_core::{EventKind, EventPayload};
    use octarium_ui_sessions::composer::{
        binding::Proposal,
        protocol::{EditorEvent, EditorSnapshot, EventKind as EditorKind, Selection},
    };

    let mut ui = MenuHarness::new(&Root::new::<DraftNavigationFixture>(|| ()), 500.0, 900.0);
    open_draft(&mut ui);
    let native_ids = |ui: &MenuHarness| {
        ui.components
            .iter()
            .filter_map(|(&id, name)| (name == macos::NAME).then_some(id))
            .collect::<Vec<_>>()
    };
    let [id] = native_ids(&ui)[..] else {
        panic!("the page must mount exactly one native editor");
    };
    let proposal: Proposal =
        serde_json::from_value(ui.component_props[&id]["proposal"].clone()).unwrap();
    let mut event = EditorEvent {
        kind: EditorKind::Adopted,
        request_id: Some(proposal.request.request_id),
        authority_request: Some(proposal.authority_request),
        source: Some(proposal.source),
        current: EditorSnapshot {
            text: proposal.request.text,
            selection: proposal.request.selection.unwrap(),
            editable: true,
        },
        marked: false,
    };
    let emit = |ui: &mut MenuHarness, event: &EditorEvent| {
        assert!(ui.core.component_event(
            id,
            EventKind::NativeEvent,
            &EventPayload::Native {
                name: "editor".into(),
                data: serde_json::to_value(event).unwrap(),
            },
        ));
        ui.settle();
    };
    emit(&mut ui, &event);
    ui.press("Show navigation");
    event.kind = EditorKind::Changed;
    event.current.text = "中😀".into();
    event.current.selection = Selection { anchor: 3, head: 3 };
    event.marked = true;
    emit(&mut ui, &event);
    let drawer_height = |ui: &MenuHarness| {
        ui.core
            .measure(ui.labels["Navigation is open"])
            .unwrap()
            .frame
            .size
            .height
            .0
    };
    open_draft(&mut ui);
    assert!(drawer_height(&ui) > 0.0);
    event.marked = false;
    emit(&mut ui, &event);
    open_draft(&mut ui);
    assert_eq!(drawer_height(&ui), 0.0);

    ui.press("Show workspace");
    assert_eq!(width(&ui, "Retained draft"), 0.0);
    open_draft(&mut ui);
    assert!(width(&ui, "Retained draft") > 480.0);
    assert_eq!(native_ids(&ui), [id]);
    assert!(!ui.updates.contains(&(id, "delete")));
}
