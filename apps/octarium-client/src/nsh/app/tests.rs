//! The workspace has one rounded clip; internal panes and the inspector share it.
mod composer_updates;
mod detail_visibility;
mod draft_navigation;
mod settings_navigation;
mod terminal_grid;
use super::{bindings::bind_settings_navigation, *};
use crate::nsh::ui::{
    pages::{
        workspace::{workspace_area, workspace_inspector, workspace_tiles},
        workspace_draft::draft_area,
    },
    shell::{inspector, sidebar},
};
use nsh_core::{Points, element::Root};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_settings::view::panel::SettingsPanel;
use octarium_ui_theme::style::{dimension, shape};
use octarium_ui_window::dock::tiling::Axis;
use octarium_ui_window::menu::tests::MenuHarness;
use std::cell::RefCell;

thread_local! {
    static TILE_NODES: RefCell<Vec<nsh_core::NodeId>> = const { RefCell::new(Vec::new()) };
}

#[component]
fn WorkspaceFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    provide_context(crate::nsh::ui::notifications::Notifications::new());
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    let tiles = workspace_tiles(
        state.clone(),
        layout.clone(),
        computed(|| Some("monospace".to_owned())),
        (computed(|| true), None),
        (
            computed(|| "monospace".to_owned()),
            computed(octarium_ui_terminal::view::TerminalFont::default),
        ),
        copy.read_only(),
        None,
    );
    let split = state.clone();
    let inspect = state.clone();
    let narrow = layout.compact;
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .optional_label(Some("Split workspace".into()))
                .on_press(move || {
                    split.split_leaf(Axis::Horizontal);
                }),
        )
        .child(
            view()
                .optional_label(Some("Inspect tile skins".into()))
                .on_press(move || {
                    TILE_NODES.with(|nodes| {
                        *nodes.borrow_mut() = inspect.leaf_focus.with(|refs| {
                            refs.values()
                                .filter_map(|reference| reference.node())
                                .collect()
                        });
                    });
                }),
        )
        .child(
            super::surfaces::style_workspace_frame(octarium_ui_window::dock::frame(narrow), narrow)
                .optional_label(Some("Workspace frame".into()))
                .child(tiles)
                .child(
                    inspector::inspector(state, layout, copy.read_only())
                        .optional_label(Some("Inspector region".into())),
                ),
        )
}

#[test]
fn shared_workspace_keeps_card_corners_and_shadows_only_the_outer_frame() {
    let mut app = MenuHarness::new(&Root::new::<WorkspaceFixture>(|| ()), 1800.0, 900.0);
    let frame = app.labels["Workspace frame"];
    let inspector = app.labels["Inspector region"];
    let outer = &app.styles[&frame];
    assert_eq!(outer.border_radius, Points(shape::CARD));
    assert!(outer.overflow_hidden);
    for side in 0..4 {
        assert_eq!(outer.borders.width(side), Points(dimension::BORDER));
    }
    assert_eq!(app.parents[&inspector], frame);
    let inner = &app.styles[&inspector];
    assert_eq!(inner.border_radius, Points::ZERO);
    assert_eq!(inner.borders.widths.left, Points(dimension::BORDER));
    assert_eq!(inner.borders.widths.top, Points::ZERO);
    assert_eq!(inner.borders.widths.right, Points::ZERO);
    assert_eq!(inner.borders.widths.bottom, Points::ZERO);

    // The actual pane helper remains square and borderless after a split.
    app.press("Split workspace");
    app.press("Inspect tile skins");
    TILE_NODES.with(|nodes| {
        let nodes = nodes.borrow();
        assert_eq!(nodes.len(), 2);
        for tile in nodes.iter() {
            let skin = &app.styles[tile];
            assert_eq!(skin.border_radius, Points::ZERO);
            for side in 0..4 {
                assert_eq!(skin.borders.width(side), Points::ZERO);
            }
        }
        let a = app.frames[&app.parents[&nodes[0]]];
        let b = app.frames[&app.parents[&nodes[1]]];
        let (left, right) = if a.origin.x < b.origin.x {
            (a, b)
        } else {
            (b, a)
        };
        assert_eq!(
            right.origin.x - left.origin.x - left.size.width,
            Points(dimension::BORDER)
        );
        let tile_root = app.parents[&app.parents[&nodes[0]]];
        let tiles = app.core.measure(tile_root).unwrap();
        let inspector = app.core.measure(inspector).unwrap();
        assert_eq!(tiles.page.x + tiles.frame.size.width, inspector.page.x);
    });
    let label = octarium_i18n::I18n::new(SupportedLocale::EnUs)
        .tr(octarium_i18n::message::MessageId::WorkspaceResizePane, &[]);
    let seam = app.labels[&label];
    let grip = app.frames[&seam];
    let center = grip.size.width.0 / 2.0;
    assert!(grip.size.width.0 > dimension::RESIZE_HANDLE);
    assert!(
        app.parents.iter().any(|(child, parent)| {
            *parent == seam
                && app.frames.get(child).is_some_and(|stroke| {
                    stroke.size.width == Points(dimension::BORDER)
                        && (stroke.origin.x.0 + stroke.size.width.0 / 2.0 - center).abs() <= 0.5
                })
        }),
        "the resting hairline is centered in the wider drag target"
    );
    assert_eq!(app.styles[&frame].border_radius, Points(shape::CARD));
}

#[component]
fn WorkspaceLandingFixture() -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let state = ViewState::fixture_unavailable();
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    state.attach_copy(copy.read_only());
    super::feedback::install(&state);
    let layout = Layout::new(&state, &Pane::new(&state));
    let edge = layout.navigation_edge;
    let model = state.model;
    let key = octarium_api::WorkspaceKey {
        backend: octarium_api::BackendId::parse("landing-fixture").unwrap(),
        workspace: octarium_domain::workspace::WorkspaceId::new(),
    };
    let settings = SettingsPanel::new(Err("isolated workspace fixture".into()));
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .optional_label(Some("Toggle workspace selection".into()))
                .on_press(move || {
                    model.update(|m| m.selected = m.selected.is_none().then(|| key.clone()));
                }),
        )
        .child(
            view()
                .optional_label(Some("Hover sidebar grip".into()))
                .on_press(move || edge.set(nsh_base::ResizeHandleState::Hovered)),
        )
        .child(super::surfaces::mount(
            state,
            layout,
            settings,
            copy.read_only(),
            None,
            material::Host::AppKit,
        ))
}

#[test]
fn landing_and_selected_workspace_use_the_same_inset_frame() {
    let root = Root::new::<WorkspaceLandingFixture>(|| ());
    let mut app = MenuHarness::new(&root, 1800.0, 900.0);
    let title = octarium_i18n::I18n::new(SupportedLocale::EnUs).tr(
        octarium_i18n::message::MessageId::ShellNoWorkspaceDetail,
        &[],
    );
    let (&text, _) = app
        .texts
        .iter()
        .find(|(id, s)| {
            **s == title
                && app
                    .core
                    .measure(**id)
                    .is_some_and(|m| m.frame.size.width > Points::ZERO)
        })
        .expect("the workspace landing text is visible");
    let content = app.parents[&text];
    let landing = app.parents[&content];
    let frame = app.parents[&landing];
    let outer = &app.styles[&frame];
    assert_eq!(outer.border_radius, Points(shape::CARD));
    assert!(outer.overflow_hidden);
    for side in 0..4 {
        assert_eq!(outer.borders.width(side), Points(dimension::BORDER));
    }
    let shadows = &outer
        .effects
        .as_ref()
        .expect("workspace shadow")
        .box_shadows;
    assert_eq!(shadows.len(), 1);
    let bounds = app.frames[&frame];
    assert_eq!(bounds.origin.x, Points(dimension::CANVAS_INSET));
    assert_eq!(bounds.origin.y, Points::ZERO);
    let button = app.core.measure(app.labels["Theme"]).unwrap();
    let canvas = app.core.measure(frame).unwrap();
    assert_eq!(button.page.y, Points(dimension::TITLEBAR_ACTION_PADDING));
    assert_eq!(
        canvas.page.y - button.page.y - button.frame.size.height,
        button.page.y
    );

    let grip = app.labels["Resize workspace sidebar"];
    let grip_frame = app.core.measure(grip).unwrap();
    let breadcrumb = app.core.measure(app.labels["Hide sidebar"]).unwrap();
    assert_eq!(
        breadcrumb.page.x,
        grip_frame.page.x + grip_frame.frame.size.width + Points(dimension::BREADCRUMB_INSET_LEFT)
    );
    assert_eq!(
        app.frames[&grip].size.width,
        Points(dimension::DRAWER_RESIZE_TARGET)
    );
    assert!(!app.has_test_id("canvas-navigation-edge"));
    app.press("Hover sidebar grip");
    let edge = app
        .core
        .measure(app.test_ids["canvas-navigation-edge"])
        .unwrap();
    assert_eq!(edge.page, canvas.page);
    assert_eq!(edge.frame.size.height, canvas.frame.size.height);

    let measure = |app: &MenuHarness| app.core.measure(landing).unwrap().frame.size.width;
    assert!(measure(&app) > Points::ZERO);
    app.press("Toggle workspace selection");
    assert_eq!(measure(&app), Points::ZERO);
    assert_eq!(app.frames[&frame], bounds);
    app.press("Toggle workspace selection");
    assert!(measure(&app) > Points::ZERO);
    assert_eq!(app.frames[&frame], bounds);
}

#[test]
fn compact_workspace_keeps_the_existing_edge_to_edge_skin() {
    let app = MenuHarness::new(&Root::new::<WorkspaceFixture>(|| ()), 500.0, 800.0);
    let outer = &app.styles[&app.labels["Workspace frame"]];
    assert_eq!(outer.border_radius, Points::ZERO);
    assert!(outer.overflow_hidden);
    assert!(
        outer
            .effects
            .as_ref()
            .is_none_or(|effects| effects.box_shadows.is_empty())
    );
    for side in 0..4 {
        assert_eq!(outer.borders.width(side), Points::ZERO);
    }
}

#[test]
fn adopt_nsh_runtime_captures_core_task_runtime_handle() {
    thread_local! {
        static CAPTURED_HANDLE: RefCell<Option<tokio::runtime::Handle>> = const { RefCell::new(None) };
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("nsh-tasks-test")
        .enable_all()
        .build()
        .unwrap();
    let expected_id = runtime.handle().id();

    #[component]
    fn CaptureRuntime() -> impl IntoElement {
        CAPTURED_HANDLE.with(|slot| *slot.borrow_mut() = super::capture_nsh_runtime());
        view()
    }

    let size = nsh_core::Size::new(Points(100.0), Points(100.0));
    let mut core = nsh_core::Core::new(nsh_core::ApproxTextEngine, size);
    core.set_task_runtime(runtime.handle().clone());
    core.mount_root(&Root::new::<CaptureRuntime>(|| ()));
    let _ = core.commit();

    let handle = CAPTURED_HANDLE
        .with(|slot| slot.borrow_mut().take())
        .expect("mounted NSH root must capture Core's task runtime handle");
    assert_eq!(handle.id(), expected_id);
    let thread_name = handle.block_on(async {
        tokio::spawn(async { std::thread::current().name().unwrap_or_default().to_owned() })
            .await
            .unwrap()
    });
    assert_eq!(thread_name, "nsh-tasks-test");
}

#[test]
fn desktop_window_declares_explicit_main_window_and_last_window_quit_mode() {
    #[component]
    fn WindowFixture() -> impl IntoElement {
        super::desktop_window(|| view().optional_label(Some("Window body".into())))
    }

    let size = nsh_core::Size::new(Points(1180.0), Points(780.0));
    let mut core = nsh_core::Core::new(nsh_core::ApproxTextEngine, size);
    let env = nsh_core::element::Environment {
        os: nsh_core::platform::Os::MacOs,
        ..Default::default()
    };
    core.set_environment(env);
    core.mount_root(&Root::new::<WindowFixture>(|| ()));
    let batch = core.commit().expect("initial commit batch");

    let opened = batch.items.into_iter().find_map(|item| {
        if let nsh_core::MountItem::Command {
            id,
            command: nsh_core::Command::Desktop(command),
        } = item
            && let nsh_core::desktop::DesktopCommand::OpenWindow(open) = *command
        {
            Some((id, open))
        } else {
            None
        }
    });

    let (window_id, opened) =
        opened.expect("NSH 0.7 app root must open an explicit desktop window");
    assert_eq!(opened.options.id, "main");
    assert_eq!(opened.options.attributes.title.as_deref(), Some("Octarium"));
    assert_eq!(opened.options.default_size, Some(size));
    assert_eq!(
        opened.options.attributes.title_bar,
        titlebar_attributes(dimension::WINDOW_HEADER).title_bar,
        "native chrome must be aligned on the first frame, not only after layout",
    );

    assert!(core.component_event(
        window_id,
        nsh_core::EventKind::Window,
        &nsh_core::EventPayload::Window(Box::new(nsh_core::desktop::WindowEvent::Closed {
            cause: nsh_core::desktop::WindowCloseCause::ClosePress,
        })),
    ));
    let close_batch = core.commit().expect("close commit batch");
    let quit_emitted = close_batch.items.into_iter().any(|item| {
        matches!(
            item,
            nsh_core::MountItem::Command {
                command: nsh_core::Command::Desktop(command),
                ..
            } if matches!(*command, nsh_core::desktop::DesktopCommand::Quit)
        )
    });
    assert!(
        quit_emitted,
        "closing the single Octarium window must emit DesktopCommand::Quit"
    );
}
