mod rename;

#[component]
fn HostMenuFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    host_pill(state, copy.read_only())
}

#[test]
fn host_selector_opens_on_primary_press_and_closes_on_escape() {
    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    let mut ui = MenuHarness::without_motion(&Root::new::<HostMenuFixture>(|| ()), 450.0, 500.0);
    assert!(!ui.has_menu());
    ui.press("Show hosts");
    assert!(ui.has_menu());
    assert!(ui.menu_items().contains("All hosts"));
    assert!(ui.menu_items().contains("Manage hosts"));
    ui.key("escape");
    assert!(!ui.has_menu());
    ui.focus(ui.labels["Show hosts"]);
    ui.settle();
    ui.key("down");
    assert!(ui.has_menu());
}

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root};
use octarium_domain::settings::locale::SupportedLocale;

use crate::nsh::{ui::shell::sidebar::*, window::model::Status};

thread_local! {
    static HOST_CONNECTION: RefCell<Option<crate::runtime::Connection>> = const { RefCell::new(None) };
}

#[component]
fn HostManagerFixture() -> impl IntoElement {
    let state = ViewState::fixture(HOST_CONNECTION.with(|slot| slot.borrow_mut().take().unwrap()));
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    )
    .read_only();
    let manager = hosts::HostManager::new();
    provide_context(manager);
    view()
        .w_full()
        .h_full()
        .child(host_pill(state.clone(), copy))
        .child(hosts::modal(state, manager, copy))
}

#[test]
fn host_menu_manage_keeps_local_and_allows_saved_host_removal() {
    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    let dir = tempfile::Builder::new()
        .prefix("hosts-ui-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let connection = crate::runtime::Connection::start_isolated(
        dir.path().join("offline.sock"),
        storage.clone(),
    )
    .unwrap();
    HOST_CONNECTION.with(|slot| slot.replace(Some(connection)));
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut ui = MenuHarness::without_motion(&Root::new::<HostManagerFixture>(|| ()), 700.0, 500.0);
    let store = crate::daemon::ProfileStore::new(storage).unwrap();
    fn wait_for(
        clock: &nsh_core::time::Clock,
        ui: &mut MenuHarness,
        ready: impl Fn(&MenuHarness) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready(ui) {
            assert!(
                Instant::now() < deadline,
                "host UI deadline; labels: {:?}",
                ui.labels
            );
            std::thread::sleep(Duration::from_millis(5));
            clock.advance_to(clock.now() + Duration::from_millis(100));
            ui.settle();
        }
    }
    fn change(ui: &mut MenuHarness, label: &str, text: &str) {
        let node = ui.labels[label];
        ui.core.input_changed(node, text, 1);
        assert!(ui.core.component_event(
            node,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: text.into(),
                count: 1
            }
        ));
        ui.settle();
    }
    ui.press("Show hosts");
    ui.press("Manage hosts");
    assert!(ui.has_test_id("host-manager"));
    assert!(ui.has_test_id("host-manager-local"));
    wait_for(&clock, &mut ui, |ui| ui.labels.contains_key("Add host"));
    assert!(!ui.labels.contains_key("Remove host"));
    ui.press("View host");
    assert!(ui.labels.contains_key("Secure listener"));
    assert!(
        ui.inputs.is_empty(),
        "opening local details asks for no TLS configuration"
    );
    ui.press("Back");
    ui.press("Add host");
    change(&mut ui, "Display name", "New node");
    change(&mut ui, "Address", "tcp://127.0.0.1:32123");
    ui.press("Save");
    wait_for(&clock, &mut ui, |ui| {
        ui.inputs.is_empty() && ui.labels.contains_key("Edit host")
    });
    assert_eq!(
        store.load().unwrap().profiles[0].configuration.label,
        "New node"
    );
    ui.press("Edit host");
    change(&mut ui, "Display name", "Renamed node");
    ui.press("Save");
    wait_for(&clock, &mut ui, |ui| {
        ui.inputs.is_empty() && ui.labels.contains_key("Remove host")
    });
    assert_eq!(
        store.load().unwrap().profiles[0].configuration.label,
        "Renamed node"
    );
    ui.press("Remove host");
    assert_eq!(store.load().unwrap().profiles.len(), 1);
    ui.press("Cancel");
    ui.press("Remove host");
    ui.press("Remove host");
    wait_for(&clock, &mut ui, |ui| !ui.labels.contains_key("Remove host"));
    assert!(store.load().unwrap().profiles.is_empty());
    assert!(ui.has_test_id("host-manager-local"));
}

#[component]
fn Fixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    state.model.update(|m| m.status = Status::Observing);
    let model = state.model;
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    view()
        .child(host_pill(state.clone(), copy.read_only()))
        .child(footer(
            state,
            computed(|| false),
            signal(false),
            copy.read_only(),
        ))
        .child(
            button()
                .accessibility_label("Fixture opening workspace")
                .on_press(move || model.update(|m| m.status = Status::OpeningWorkspace)),
        )
        .child(
            button()
                .accessibility_label("Fixture server hostname")
                .on_press(move || {
                    model.update(|m| m.server_hostname = Some("remote-machine".into()));
                }),
        )
        .child(
            button()
                .accessibility_label("Fixture absent hostname")
                .on_press(move || model.update(|m| m.server_hostname = None)),
        )
        .child(
            button()
                .accessibility_label("Fixture connection failed")
                .on_press(move || {
                    model.update(|m| m.status = Status::ObservationUnavailable);
                }),
        )
}
#[derive(Clone, PartialEq, Props)]
struct FooterActionsFixtureProps {
    chinese: bool,
    update: bool,
}

#[component]
fn FooterActionsFixture(props: FooterActionsFixtureProps) -> impl IntoElement {
    if props.update {
        provide_context(crate::updates::Updates::fixture_available());
    }
    let locale = if props.chinese {
        SupportedLocale::ZhCn
    } else {
        SupportedLocale::EnUs
    };
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(locale))),
        SignalEquals::Never,
    );
    let settings_open = signal(false);
    view()
        .child(footer(
            ViewState::fixture_unavailable(),
            computed(|| false),
            settings_open,
            copy.read_only(),
        ))
        .child(when(
            move || settings_open.get(),
            || text("Settings opened"),
        ))
}

#[test]
fn footer_actions_stay_aligned_and_settings_keeps_keyboard_feedback() {
    use nsh_core::{AccessibilityRole, platform::Appearance, tailwind::state};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    for (width, chinese, appearance, archives_label, settings_label) in [
        (240.0, true, Appearance::Dark, "归档", "设置"),
        (300.0, false, Appearance::Light, "Archives", "Settings"),
    ] {
        let root = Root::new::<FooterActionsFixture>(move || FooterActionsFixtureProps {
            chinese,
            update: !chinese,
        });
        let mut ui = MenuHarness::without_motion(&root, width, 500.0);
        ui.core.set_appearance(appearance);
        ui.settle();
        let settings = ui.labels[settings_label];
        let archive_text = *ui
            .texts
            .iter()
            .find(|(_, text)| *text == archives_label)
            .unwrap()
            .0;
        let archives = std::iter::successors(Some(archive_text), |id| ui.parents.get(id).copied())
            .find(|id| {
                ui.accessibility
                    .get(id)
                    .is_some_and(|a| a.role == AccessibilityRole::Button)
            })
            .expect("archives is a semantic button");
        let a = ui.core.measure(archives).unwrap();
        let b = ui.core.measure(settings).unwrap();
        assert_eq!(a.frame.size, b.frame.size);
        assert_eq!(a.frame.size.height, px(dimension::SIDEBAR_FOOTER_BUTTON));
        assert_eq!(a.page.y, b.page.y);
        if !chinese {
            let update = ui.core.measure(ui.labels["Open Download Page"]).unwrap();
            assert!(update.page.y + update.frame.size.height <= a.page.y);
            assert!(ui.texts.values().any(|text| text.contains("0.2.0")));
        } else {
            assert!(!ui.texts.values().any(|text| text.contains("0.2.0")));
        }
        assert!(a.page.x + a.frame.size.width < b.page.x);
        assert!(b.page.x + b.frame.size.width <= px(width));
        let rest = ui.styles[&settings].clone();
        assert_eq!(rest.background_color, ui.styles[&archives].background_color);
        assert_eq!(rest.border_radius, px(shape::CONTROL));
        assert_eq!(rest.borders.widths.top, px(dimension::BORDER));
        assert!(ui.styles[&archives].opacity < rest.opacity);
        ui.focus(settings);
        ui.core
            .set_states(settings, state::FOCUSED | state::FOCUS_VISIBLE);
        ui.settle();
        assert_ne!(rest.outline, ui.styles[&settings].outline);
        ui.press(settings_label);
        assert!(ui.texts.values().any(|text| text == "Settings opened"));
    }
}

#[test]
fn sidebar_footer_states_actions_not_connection_status() {
    fn visible_texts(texts: &HashMap<NodeId, String>) -> Vec<String> {
        let mut values: Vec<String> = texts.values().cloned().collect();
        values.sort_unstable();
        values.dedup();
        values
    }
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(280.0), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| ()));
    let mut texts = HashMap::<NodeId, String>::new();
    let mut labels = HashSet::new();
    let mut fail = None;
    let mut opening = None;
    let mut hostname = None;
    let mut absent = None;
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Text { id, text, .. } => {
                texts.insert(id, text.text.clone());
            }
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    if label.as_ref() == "Fixture connection failed" {
                        fail = Some(id);
                    }
                    if label.as_ref() == "Fixture opening workspace" {
                        opening = Some(id);
                    }
                    if label.as_ref() == "Fixture server hostname" {
                        hostname = Some(id);
                    }
                    if label.as_ref() == "Fixture absent hostname" {
                        absent = Some(id);
                    }
                    labels.insert(label.to_string());
                }
            }
            _ => {}
        }
    }
    assert!(labels.contains("Reconnect"));
    assert!(
        !labels.contains("Sessions"),
        "the paused list has no footer entry"
    );
    let mut i18n = octarium_i18n::I18n::new(SupportedLocale::EnUs);
    let unavailable = i18n.tr(MessageId::CoreUnavailable, &[]);
    let hostname_node = *texts
        .iter()
        .find(|(_, text)| **text == unavailable)
        .expect("missing metadata is explicitly unavailable, not the local hostname")
        .0;
    assert!(core.component_event(hostname.unwrap(), EventKind::Press, &EventPayload::None));
    for item in core.commit().unwrap().items {
        if let MountItem::Text { id, text, .. } = item {
            texts.insert(id, text.text.clone());
        }
    }
    assert_eq!(texts[&hostname_node], "remote-machine");
    assert!(core.component_event(opening.unwrap(), EventKind::Press, &EventPayload::None));
    let mut i18n = octarium_i18n::I18n::new(SupportedLocale::EnUs);
    let opening_copy = i18n.tr(MessageId::StatusOpeningWorkspace, &[]);
    // Observing -> opening changes no sidebar output, so no commit is valid.
    if let Some(commit) = core.commit() {
        assert!(
            !commit.items.into_iter().any(
                |item| matches!(item, MountItem::Text { text, .. } if text.text == opening_copy)
            )
        );
    }
    let before_failure = visible_texts(&texts);
    assert!(core.component_event(fail.unwrap(), EventKind::Press, &EventPayload::None));
    if let Some(commit) = core.commit() {
        for item in commit.items {
            if let MountItem::Text { id, text, .. } = item {
                texts.insert(id, text.text.clone());
            }
        }
    }
    assert_eq!(
        texts[&hostname_node], "remote-machine",
        "the host pill states the host, never the connection status"
    );
    assert_eq!(
        visible_texts(&texts),
        before_failure,
        "a failed observation adds no sidebar copy; health belongs to the host pill"
    );
    assert!(core.component_event(absent.unwrap(), EventKind::Press, &EventPayload::None));
    for item in core.commit().unwrap().items {
        if let MountItem::Text { id, text, .. } = item {
            texts.insert(id, text.text.clone());
        }
    }
    assert_eq!(texts[&hostname_node], unavailable);
}

#[test]
fn mounted_sidebar_project_drag_animates_sibling_displacement_and_persists_order() {
    mounted_sidebar_drag(DragCase::Project);
}

#[test]
fn mounted_sidebar_workspace_drag_makes_room_only_in_its_own_project() {
    mounted_sidebar_drag(DragCase::Workspace);
}

#[test]
fn mounted_sidebar_workspace_drag_reduced_motion_tracks_without_spring() {
    mounted_sidebar_drag(DragCase::ReducedMotion);
}

#[test]
fn mounted_sidebar_workspace_drop_on_another_project_returns_without_reordering() {
    mounted_sidebar_drag(DragCase::OutsideProject);
}

enum DragCase {
    Project,
    Workspace,
    ReducedMotion,
    OutsideProject,
}

fn mounted_sidebar_drag(case: DragCase) {
    use nsh_core::{
        PointerType, TouchEvent, TouchPhase, TouchPoint, TransformKind, TransitionProps, ViewStyle,
        geometry::Point,
    };
    use octarium_client_store::{ClientStore, ProjectKey, Selector};
    use octarium_domain::workspace::{ProjectId, WorkspaceId};

    use crate::nsh::{
        ui::shell::layout::Layout,
        window::{model::ProjectRow as RegistryProject, pane::projection::Pane},
    };

    let workspace = !matches!(case, DragCase::Project);
    let reduce_motion = matches!(case, DragCase::ReducedMotion);
    let outside = matches!(case, DragCase::OutsideProject);
    let dir = tempfile::tempdir().unwrap();
    let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();

    let (mut snapshot, _) = crate::runtime::rename::tests::model();
    let mut ws_a = snapshot.workspaces.pop().unwrap();
    ws_a.title = "Workspace A".into();
    let p_a = ws_a.project_id.clone();
    let p_b = ProjectId::from_persisted_path(std::path::Path::new("/project-b")).unwrap();
    let p_c = ProjectId::from_persisted_path(std::path::Path::new("/project-c")).unwrap();
    snapshot.projects = vec![
        RegistryProject {
            archived: false,
            id: p_a.clone(),
            title: "Project A".into(),
            version: None,
        },
        RegistryProject {
            archived: false,
            id: p_b.clone(),
            title: "Project B".into(),
            version: None,
        },
        RegistryProject {
            archived: false,
            id: p_c.clone(),
            title: "Project C".into(),
            version: None,
        },
    ];
    let mut ws_b = ws_a.clone();
    ws_b.title = "Workspace B".into();
    ws_b.project_id = if workspace { p_a.clone() } else { p_b.clone() };
    ws_b.key.workspace = WorkspaceId::parse("ws-b").unwrap();
    let workspace_order = vec![ws_b.key.workspace.clone(), ws_a.key.workspace.clone()];
    snapshot.workspaces = vec![ws_a, ws_b];
    snapshot.registry_version = Some(octarium_api::snapshots::RegistryVersion {
        generation: "sidebar-drag".into(),
        revision: 1,
    });
    snapshot.connected = true;
    snapshot.registry_request = Some(snapshot.request);
    let backend = snapshot.registry_service.as_ref().unwrap().backend.clone();

    thread_local! {
        static MOUNT_INPUT: RefCell<Option<(ClientStore, crate::runtime::snapshot::Snapshot)>> =
            const { RefCell::new(None) };
    }
    MOUNT_INPUT.with(|slot| *slot.borrow_mut() = Some((store.clone(), snapshot)));

    #[component]
    fn SidebarFixture() -> impl IntoElement {
        let (store, snapshot) = MOUNT_INPUT.with(|slot| slot.borrow_mut().take().unwrap());
        let state = ViewState::fixture_unavailable();
        let _ = state.presentation.set(store);
        state.model.set(snapshot.into());
        let pane = Pane::new(&state.for_leaf(0));
        let layout = Layout::new(&state, &pane);
        layout.navigation_overlay_open.set(true);
        let copy = signal_with(
            Rc::new(RefCell::new(octarium_i18n::I18n::new(
                SupportedLocale::EnUs,
            ))),
            SignalEquals::Never,
        );
        navigation(state, layout, signal(false), copy.read_only())
    }

    let viewport = nsh_core::Size::new(Points(280.0), Points(600.0));
    let mut core = Core::new(ApproxTextEngine, viewport);
    core.set_tree_order_tracking(true);
    core.set_environment(nsh_core::element::Environment {
        window: viewport,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        reduce_motion,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SidebarFixture>(|| ()));

    struct MountState {
        parents: HashMap<NodeId, NodeId>,
        labels: HashMap<String, NodeId>,
        markers: HashMap<String, NodeId>,
        view_styles: HashMap<NodeId, ViewStyle>,
        tree_order: Vec<NodeId>,
    }
    impl MountState {
        fn apply(&mut self, batch: nsh_core::MountBatch) {
            for item in batch.items {
                match item {
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Remove { id } => {
                        self.parents.remove(&id);
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(label.to_string(), id);
                        }
                        if let Some(marker) = props.test_id {
                            self.markers.insert(marker.to_string(), id);
                        }
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.view_styles.insert(id, *style);
                    }
                    MountItem::TreeOrder(order) => {
                        self.tree_order = order;
                    }
                    _ => {}
                }
            }
        }
        fn ancestors(&self, mut node: NodeId) -> Vec<NodeId> {
            let mut chain = vec![node];
            while let Some(&p) = self.parents.get(&node) {
                chain.push(p);
                node = p;
            }
            chain
        }
        fn translate_y(&self, node: NodeId) -> f32 {
            self.view_styles[&node]
                .transform
                .ops()
                .iter()
                .find(|op| op.kind == TransformKind::TranslateY)
                .map_or(0.0, |op| op.value)
        }
    }

    let mut mounted = MountState {
        parents: HashMap::new(),
        labels: HashMap::new(),
        markers: HashMap::new(),
        view_styles: HashMap::new(),
        tree_order: Vec::new(),
    };
    if let Some(batch) = core.commit() {
        mounted.apply(batch);
    }

    let (a, b, c) = if workspace {
        (
            "Select workspace Workspace A",
            "Select workspace Workspace B",
            "Collapse project Project B",
        )
    } else {
        (
            "Collapse project Project A",
            "Collapse project Project B",
            "Collapse project Project C",
        )
    };
    let btn_a = mounted.labels[a];
    let btn_b = mounted.labels[b];
    let btn_c = mounted.labels[c];

    // Find the shared list parent and each project's `row_wrapper` child inside it.
    let chain_a = mounted.ancestors(btn_a);
    let chain_b = mounted.ancestors(btn_b);
    let chain_c = mounted.ancestors(btn_c);
    let row_wrapper_in = |chain: &[NodeId], list_parent: NodeId| -> NodeId {
        chain
            .windows(2)
            .find(|w| w[1] == list_parent)
            .map(|w| w[0])
            .unwrap()
    };
    let list_parent = *chain_a
        .iter()
        .find(|id| chain_b.contains(id) && chain_c.contains(id))
        .expect("shared list container");
    let wrap_a = row_wrapper_in(&chain_a, list_parent);
    let wrap_b = row_wrapper_in(&chain_b, list_parent);
    let wrap_c = row_wrapper_in(&chain_c, list_parent);

    // Measure actual laid-out frames in Core.
    let m_a = core.measure(wrap_a).unwrap();
    let host = core
        .measure(mounted.markers["sidebar-host-trigger"])
        .unwrap();
    let switcher = core
        .measure(mounted.markers["sidebar-view-switcher"])
        .unwrap();
    assert!((host.page.x.0 - switcher.page.x.0).abs() < 0.5);
    assert!((host.page.x.0 - m_a.page.x.0).abs() < 0.5);

    let height = dimension::MOBILE_TOUCH;
    assert_eq!(host.frame.size.height.0, height);
    assert_eq!(
        switcher.frame.size.height.0,
        height + 2.0 * (style::space::XXS + dimension::BORDER)
    );
    let measure_button = |label: &str| core.measure(mounted.labels[label]).unwrap();
    let refresh = measure_button("Reconnect");
    let create = measure_button("New workspace");
    assert!(!mounted.labels.contains_key("Add a project folder"));
    assert_eq!(refresh.frame.size.height.0, height);
    assert_eq!(create.frame.size.height.0, height);
    let create_center = create.page.y.0 + create.frame.size.height.0 / 2.0;
    let switcher_center = switcher.page.y.0 + switcher.frame.size.height.0 / 2.0;
    assert!((create_center - switcher_center).abs() < 0.5);
    assert!(switcher.page.x + switcher.frame.size.width <= create.page.x);
    assert!(
        (refresh.page.x.0 + refresh.frame.size.width.0
            - create.page.x.0
            - create.frame.size.width.0)
            .abs()
            < 0.5
    );

    let m_b = core.measure(wrap_b).unwrap();
    let m_c = core.measure(wrap_c).unwrap();
    let start_y = m_a.page.y.0 + m_a.frame.size.height.0 * 0.5;
    let target_y = m_b.page.y.0
        + if workspace {
            m_b.frame.size.height.0 * 0.75
        } else {
            (m_c.page.y.0 - m_b.page.y.0) * 0.75
        };
    let x = m_a.page.x.0 + 40.0;

    let dispatch_touch = |core: &mut Core<ApproxTextEngine>, phase: TouchPhase, y: f32, t: f64| {
        let path = if phase == TouchPhase::Start {
            chain_a.clone()
        } else {
            Vec::new()
        };
        let payload = EventPayload::Touch(Box::new(TouchEvent {
            phase,
            timestamp: t,
            modifiers: Default::default(),
            activated: None,
            points: vec![TouchPoint {
                id: 1,
                target: btn_a,
                path,
                page: Point::new(px(x), px(y)),
                location: Point::new(px(40.0), px(10.0)),
                changed: true,
                pointer_type: PointerType::Mouse,
                pressure: 0.5,
                tilt_x: 0.0,
                tilt_y: 0.0,
                coalesced: Vec::new(),
                eraser: false,
                barrel: false,
            }],
        }));
        core.component_event(chain_a[chain_a.len() - 1], EventKind::Touch, &payload);
    };

    let pump = |core: &mut Core<ApproxTextEngine>, mounted: &mut MountState| {
        for _ in 0..4 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                mounted.apply(batch);
            }
        }
    };

    // Start touch -> move by +8pt to claim touches -> move past Project B midpoint.
    dispatch_touch(&mut core, TouchPhase::Start, start_y, 0.0);
    pump(&mut core, &mut mounted);
    dispatch_touch(&mut core, TouchPhase::Move, start_y + 8.0, 16.0);
    pump(&mut core, &mut mounted);
    dispatch_touch(&mut core, TouchPhase::Move, target_y, 32.0);
    pump(&mut core, &mut mounted);

    // Dragged Project A follows pointer without transform transition lag.
    assert!(
        mounted.translate_y(wrap_a) > 20.0,
        "dragged project should track pointer downward"
    );
    assert!(
        mounted.view_styles[&wrap_a].transition.is_none(),
        "dragged project must track 1:1 without transition lag"
    );

    // The crossed sibling makes room by the stride of the dragged entry.
    let expected_shift = -(m_b.page.y.0 - m_a.page.y.0);
    assert!(
        (mounted.translate_y(wrap_b) - expected_shift).abs() < 0.5,
        "B should displace by -stride(A) ({expected_shift}), got {}",
        mounted.translate_y(wrap_b)
    );
    assert_eq!(
        mounted.view_styles[&wrap_b]
            .transition
            .is_some_and(|t| t.properties.has(TransitionProps::TRANSFORM)),
        !reduce_motion,
        "only animate the displaced sibling when motion is enabled"
    );
    assert_eq!(mounted.translate_y(wrap_c), 0.0);

    let release_y = if outside {
        m_c.page.y.0 + m_c.frame.size.height.0 * 0.5
    } else {
        target_y
    };
    dispatch_touch(&mut core, TouchPhase::End, release_y, 48.0);
    pump(&mut core, &mut mounted);

    if outside {
        assert!(
            store
                .read(&Selector::order(ProjectKey {
                    backend: backend.clone(),
                    project: p_a
                }))
                .value
                .workspaces
                .is_empty()
        );
        assert!(
            store
                .read(&Selector::project_order(backend))
                .value
                .projects
                .is_empty()
        );
        assert_eq!(mounted.translate_y(wrap_a), 0.0);
        assert_eq!(mounted.translate_y(wrap_b), 0.0);
        return;
    }
    if workspace {
        assert_eq!(
            store
                .read(&Selector::order(ProjectKey {
                    backend: backend.clone(),
                    project: p_a
                }))
                .value
                .workspaces,
            workspace_order
        );
        assert!(
            store
                .read(&Selector::project_order(backend))
                .value
                .projects
                .is_empty()
        );
    } else {
        assert_eq!(
            store.read(&Selector::project_order(backend)).value.projects,
            vec![p_b, p_a, p_c]
        );
    }
    if reduce_motion {
        assert_eq!(mounted.translate_y(wrap_a), 0.0);
    }
    let pos_a = mounted
        .tree_order
        .iter()
        .position(|id| *id == wrap_a)
        .unwrap();
    let pos_b = mounted
        .tree_order
        .iter()
        .position(|id| *id == wrap_b)
        .unwrap();
    let pos_c = mounted
        .tree_order
        .iter()
        .position(|id| *id == wrap_c)
        .unwrap();
    assert!(
        pos_b < pos_a && pos_a < pos_c,
        "rendered order should be [B, A, C], got positions B={pos_b}, A={pos_a}, C={pos_c}"
    );
}

#[test]
fn update_prompt_stays_on_one_line_above_the_divider_and_dismisses_from_its_corner() {
    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    let inset = dimension::SIDEBAR_FOOTER_INSET_X;
    let render = |width: f32| {
        let root = Root::new::<FooterActionsFixture>(|| FooterActionsFixtureProps {
            chinese: false,
            update: true,
        });
        let mut ui = MenuHarness::without_motion(&root, width, 500.0);
        ui.settle();
        let title = *ui
            .texts
            .iter()
            .find(|(_, text)| text.contains("0.2.0"))
            .expect("the update title is mounted")
            .0;
        use nsh_core::AccessibilityRole;
        let archive_text = *ui
            .texts
            .iter()
            .find(|(_, text)| *text == "Archives")
            .expect("the archive label is mounted")
            .0;
        let archives = ui
            .core
            .measure(
                std::iter::successors(Some(archive_text), |id| ui.parents.get(id).copied())
                    .find(|id| {
                        ui.accessibility
                            .get(id)
                            .is_some_and(|a| a.role == AccessibilityRole::Button)
                    })
                    .expect("archives is a semantic button"),
            )
            .unwrap();
        let update = ui.core.measure(ui.labels["Open Download Page"]).unwrap();
        let dismiss = ui.core.measure(ui.labels["Dismiss"]).unwrap();
        assert!(
            ui.texts
                .values()
                .all(|text| !text.contains("Remind Me Later")),
            "the dismiss control replaces the reminder button"
        );
        // The prompt's action spans the footer width above the archive row.
        assert!((update.page.x.0 - inset).abs() < 0.5);
        assert!((update.page.x.0 + update.frame.size.width.0 - (width - inset)).abs() < 0.5);
        assert!(update.page.y + update.frame.size.height <= archives.page.y);
        assert!(dismiss.page.y < update.page.y);
        assert!(dismiss.page.x.0 > update.page.x.0 + update.frame.size.width.0 / 2.0);
        ui.core.measure(title).unwrap().frame.size.height
    };
    assert_eq!(
        render(240.0),
        render(900.0),
        "the title keeps one line and truncates instead of wrapping"
    );
}
