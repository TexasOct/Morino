//! Headless production decorations and window-local read lifecycle.
use crate::nsh::window::feature_states;
use nsh_core::{Color, element::Root};
use octarium_api::ServiceId;
use octarium_domain::RuntimeState;
use octarium_ui_sessions::reading::row::{RowRecord, SessionRow};

use super::*;
use octarium_ui_sessions::window::tab::SessionTabSnapshot;
use octarium_ui_window::menu::tests::MenuHarness;

thread_local! {
    static INDICATORS: RefCell<std::collections::HashMap<String, Indicator>> = RefCell::new(Default::default());
}
fn row(name: &str) -> SessionRow {
    SessionRow::from_record(RowRecord {
        reading_namespace: 0,
        key: key(name),
        title: name.into(),
        state: RuntimeState::Running,
        revision: 1,
        generation: Some(1),
        incarnation: Some(1),
        transcript: Default::default(),
        composer: Default::default(),
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        recovery_status: String::new(),
        permissions: Vec::new(),
        permission_timeout: None,
        history_error: None,
    })
}
#[component]
fn ActivityFixture() -> impl IntoElement {
    use octarium_ui_window::dock::tiling::Axis;
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    state.observe_tab_foreground();
    state.model.update(|model| {
        model.selected = Some(key("a").workspace);
        model.connected = true;
        model.status = crate::nsh::window::model::Status::Observing;
        model.service = Some(ServiceId {
            backend: key("a").workspace.backend,
            epoch: 1,
        });
    });
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows = vec![row("a"), row("b")];
            for name in ["a", "b"] {
                store.session_tabs.insert(
                    key(name),
                    SessionTabSnapshot {
                        settings_agent: Some("pi".into()),
                        history_loading: false,
                        completion: None,
                        unread: false,
                        last_activity: None,
                    },
                );
            }
        });
    }
    let right = state.split_leaf(Axis::Horizontal).unwrap();
    let left = state.for_leaf(0);
    let other = state.for_leaf(right.0);
    left.selected.set(Some(key("a")));
    left.primary_surface.set(true);
    other.selected.set(Some(key("b")));
    other.primary_surface.set(true);
    left.activate();
    let activity = state.clone();
    effect(move || {
        let values = ["a", "b"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    activity.tab_indicator(
                        &key(name).workspace,
                        &octarium_ui_sessions::window::identity::item(&key(name)),
                    ),
                )
            })
            .collect();
        INDICATORS.with(|slot| *slot.borrow_mut() = values);
    });
    let finish = state.clone();
    let focus = other.clone();
    let close = state.clone();
    let reopen = state.clone();
    let offline = state.clone();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    let pane = Pane::new(&left);
    let layout = Layout::new(&left, &pane);
    view()
        .flex_col()
        .w(px(620.0))
        .child(tabs(
            left,
            layout,
            pane,
            computed(|| true),
            copy.read_only(),
        ))
        .child(view().label("finish").on_press(move || {
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    for row in &mut store.rows {
                        row.state = RuntimeState::Idle;
                        store.session_tabs.get_mut(&row.key).unwrap().completion =
                            Some(("work:1".into(), Outcome::Success));
                        store.session_tabs.get_mut(&row.key).unwrap().unread = true;
                    }
                });
            }
        }))
        .child(
            view()
                .label("focus right")
                .on_press(move || focus.activate()),
        )
        .child(view().label("close b").on_press(move || {
            close.closed_tabs.update(|tabs| {
                tabs.push((
                    key("b").workspace,
                    octarium_ui_sessions::window::identity::item(&key("b")),
                ))
            })
        }))
        .child(
            view()
                .label("reopen b")
                .on_press(move || reopen.closed_tabs.update(|tabs| tabs.clear())),
        )
        .child(view().label("offline").on_press(move || {
            offline.model.update(|model| {
                model.connected = false;
                model.service = None;
            })
        }))
}
fn indicator(name: &str) -> Indicator {
    INDICATORS.with(|slot| slot.borrow()[name])
}
fn environment(focused: bool, reduced_motion: bool) -> nsh_core::element::Environment {
    let mut window = nsh_core::desktop::WindowState::default();
    window.focused = focused;
    window.visible = true;
    nsh_core::element::Environment {
        window: nsh_core::Size::new(nsh_core::Points(620.0), nsh_core::Points(400.0)),
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        lifecycle: if focused {
            nsh_core::platform::Lifecycle::Active
        } else {
            nsh_core::platform::Lifecycle::Inactive
        },
        window_state: Some(window),
        reduce_motion: reduced_motion,
        ..Default::default()
    }
}
fn activity_harness() -> MenuHarness {
    let mut app = MenuHarness::new(&Root::new::<ActivityFixture>(|| ()), 620.0, 400.0);
    app.core.set_environment(environment(true, false));
    app.settle();
    app
}
#[test]
fn production_tab_keeps_equal_status_brand_and_title_gaps() {
    use nsh_core::{ApproxTextEngine, Core, MountItem, Points, Size, ViewKind};

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(620.0), Points(400.0)));
    core.set_environment(environment(true, false));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ActivityFixture>(|| ()));
    let mut title = None;
    let mut texts = Vec::new();
    let mut parents = std::collections::HashMap::new();
    let mut tabs = std::collections::HashSet::new();
    let mut images = std::collections::HashSet::new();
    for _ in 0..24 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::Text { id, text, .. } if text.text == "a" => title = Some(id),
                MountItem::Text { text, .. } => texts.push(text.text.to_string()),
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(child, parent);
                }
                MountItem::ViewProps { id, props }
                    if props.accessibility.role == AccessibilityRole::Tab =>
                {
                    tabs.insert(id);
                }
                MountItem::Create {
                    id,
                    kind: ViewKind::Image | ViewKind::Canvas,
                } => {
                    images.insert(id);
                }
                _ => {}
            }
        }
    }
    let title_id = title.unwrap_or_else(|| panic!("production tab title; texts={texts:?}"));
    let mut tab = title_id;
    while !tabs.contains(&tab) {
        tab = parents[&tab];
    }
    let within = |id| {
        let mut current = id;
        while let Some(parent) = parents.get(&current) {
            if *parent == tab {
                return true;
            }
            current = *parent;
        }
        false
    };
    let brand_id = *images
        .iter()
        .find(|id| within(**id))
        .expect("official brand mark");
    let brand = core.measure(brand_id).unwrap();
    let title = core.measure(title_id).unwrap();
    let mut group_id = brand_id;
    loop {
        group_id = parents[&group_id];
        let group = core.measure(group_id).unwrap();
        if group.frame.size.width.0 > dimension::ICON + 0.5 {
            // The light belongs to the brand mark; the title keeps the tab's
            // content rhythm, so the two gaps are deliberately different.
            let leading_inset = group.page.x.0 - core.measure(tab).unwrap().page.x.0;
            assert!(
                (leading_inset - dimension::TAB_INSET_X).abs() <= 0.5,
                "tab contents start at {leading_inset}pt"
            );
            let light_to_brand = brand.page.x.0 - group.page.x.0 - dimension::STATUS_DOT;
            let brand_to_title = title.page.x.0 - brand.page.x.0 - brand.frame.size.width.0;
            assert!(
                (light_to_brand - dimension::TAB_STATUS_GAP).abs() <= 0.5,
                "light to brand: {light_to_brand}"
            );
            assert!(
                (brand_to_title - dimension::TAB_GAP).abs() <= 0.5,
                "brand to title: {brand_to_title}"
            );
            break;
        }
        assert_ne!(
            group_id, tab,
            "status and brand have a shared decoration group"
        );
    }
}

#[test]
fn inactive_split_is_not_read_and_closing_reopening_cannot_replay_result() {
    let mut app = activity_harness();
    assert_eq!(indicator("a").status, StatusLight::Running);
    assert_eq!(indicator("b").status, StatusLight::Running);
    app.press("finish");
    assert_eq!(indicator("a").unread, None);
    assert_eq!(
        indicator("a").status,
        StatusLight::Normal,
        "a finished turn is normal again, not a standing light"
    );
    assert_eq!(
        indicator("b").unread,
        Some(Outcome::Success),
        "visible inactive split is not read"
    );
    app.press("close b");
    app.press("reopen b");
    assert_eq!(
        indicator("b").unread,
        None,
        "backend unread=true cannot replay acknowledged result"
    );
}
#[test]
fn focus_reads_exact_active_pane_but_unavailable_content_does_not() {
    let mut app = activity_harness();
    app.press("finish");
    app.press("focus right");
    assert_eq!(indicator("b").unread, None);
    drop(app);
    let mut app = activity_harness();
    app.press("finish");
    app.press("offline");
    app.press("focus right");
    assert_eq!(indicator("b").unread, Some(Outcome::Success));
}

#[test]
fn background_completion_is_unread_until_the_window_regains_focus() {
    let mut app = activity_harness();
    app.core.set_environment(environment(false, false));
    app.settle();
    app.press("finish");
    assert_eq!(indicator("a").unread, Some(Outcome::Success));
    app.core.set_environment(environment(true, false));
    app.settle();
    assert_eq!(indicator("a").unread, None);
    assert_eq!(indicator("b").unread, Some(Outcome::Success));
}

#[component]
fn MarksFixture() -> impl IntoElement {
    use octarium_domain::workspace::TerminalAgentKind;
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    )
    .read_only();
    let make = move |terminal: bool, indicator: Indicator| {
        let status = computed(move || indicator.status);
        let tab = if terminal {
            octarium_ui_terminal::view::TerminalTab {
                projection: None,
                agent_kind: Some(TerminalAgentKind::Pi),
                status: Some(status),
                copy: Some(copy),
            }
            .parts()
            .decoration
        } else {
            octarium_ui_sessions::window::tab::SessionTab {
                facts: octarium_ui_sessions::window::tab::SessionTabFacts {
                    saved: Some(octarium_ui_sessions::window::tab::SavedLabel {
                        title: "marks".to_owned(),
                        agent: Some(TerminalAgentKind::Pi),
                    }),
                    ..Default::default()
                },
                state: None,
                status: Some(status),
                copy: Some(copy),
            }
            .parts()
            .decoration
        };
        view().child(tab)
    };
    let running = Indicator {
        status: StatusLight::Running,
        unread: None,
    };
    let error = Indicator {
        status: StatusLight::Error,
        unread: Some(Outcome::Error),
    };
    view()
        .flex_col()
        .items_start()
        .child(
            view()
                .label("native normal")
                .child(make(false, Indicator::default())),
        )
        .child(view().label("native running").child(make(false, running)))
        .child(view().label("native error").child(make(false, error)))
        .child(
            view()
                .label("terminal normal")
                .child(make(true, Indicator::default())),
        )
        .child(view().label("terminal running").child(make(true, running)))
        .child(view().label("terminal error").child(make(true, error)))
        .child(view().label("native finished unread").child(make(
            false,
            Indicator {
                status: StatusLight::Normal,
                unread: Some(Outcome::Success),
            },
        )))
}

fn animation_count(app: &MenuHarness, label: &str) -> usize {
    app.styles
        .iter()
        .filter(|(id, style)| {
            if style.animation.is_none() {
                return false;
            }
            let mut current = **id;
            while let Some(parent) = app.parents.get(&current) {
                if *parent == app.labels[label] {
                    return true;
                }
                current = *parent;
            }
            false
        })
        .count()
}
fn decoration_width(app: &MenuHarness, label: &str) -> f32 {
    // Wrapper views stretch, so measure the decoration's only direct child.
    let decoration = *app
        .parents
        .iter()
        .find(|(_, parent)| **parent == app.labels[label])
        .unwrap()
        .0;
    app.core.measure(decoration).unwrap().frame.size.width.0
}

#[test]
fn reduce_motion_disables_the_running_pulse_on_both_surfaces() {
    let mut app = MenuHarness::new(&Root::new::<MarksFixture>(|| ()), 400.0, 240.0);
    for label in ["native running", "terminal running"] {
        assert!(animation_count(&app, label) > 0, "{label}");
    }
    app.core.set_environment(environment(true, true));
    app.settle();
    for label in ["native running", "terminal running"] {
        assert_eq!(animation_count(&app, label), 0, "{label}");
    }
}

#[test]
fn a_session_reserves_a_light_while_a_terminal_glyph_is_its_own() {
    let app = MenuHarness::new(&Root::new::<MarksFixture>(|| ()), 400.0, 320.0);
    let light = dimension::STATUS_DOT + dimension::TAB_STATUS_GAP;
    for label in ["native normal", "native finished unread"] {
        assert!(
            (decoration_width(&app, label) - dimension::ICON).abs() <= 0.5,
            "{label}: a normal tab draws no light and no slot"
        );
    }
    for label in ["native running", "native error"] {
        assert!(
            (decoration_width(&app, label) - light - dimension::ICON).abs() <= 1.0,
            "{label}: one light on the brand mark"
        );
    }
    for label in ["terminal normal", "terminal running", "terminal error"] {
        assert!(
            (decoration_width(&app, label) - dimension::ICON * 2.0 - dimension::TAB_MARK_GAP).abs()
                <= 1.0,
            "{label}: the glyph is type and status, so no light is added beside it"
        );
    }
}

#[test]
fn error_is_steady_and_only_running_pulses() {
    let app = MenuHarness::new(&Root::new::<MarksFixture>(|| ()), 400.0, 320.0);
    for label in ["native running", "terminal running"] {
        assert!(animation_count(&app, label) > 0, "{label}");
    }
    for label in [
        "native normal",
        "native error",
        "native finished unread",
        "terminal normal",
        "terminal error",
    ] {
        assert_eq!(animation_count(&app, label), 0, "{label}: steady or unlit");
    }
}

#[test]
fn both_surfaces_preserve_authored_brand_fills_in_every_status() {
    let app = MenuHarness::new(&Root::new::<MarksFixture>(|| ()), 400.0, 320.0);
    let mut pi = vec![Color(0xf09082ff), Color(0x4d9abfff), Color(0xf1be58ff)];
    pi.sort_by_key(|color| color.0);
    for label in [
        "native normal",
        "native running",
        "native error",
        "terminal normal",
        "terminal running",
        "terminal error",
    ] {
        assert_eq!(app.icon_fills(app.labels[label]), pi, "{label}");
    }
}

#[test]
fn terminal_tabs_light_the_type_glyph_itself_and_keep_the_brand_static() {
    let app = MenuHarness::new(&Root::new::<MarksFixture>(|| ()), 400.0, 480.0);
    for label in ["terminal normal", "terminal running", "terminal error"] {
        let root = app.labels[label];
        let within = |id: nsh_core::NodeId| {
            let mut node = id;
            while let Some(parent) = app.parents.get(&node) {
                if *parent == root {
                    return true;
                }
                node = *parent;
            }
            false
        };
        let mut icons: Vec<_> = app
            .images
            .iter()
            .filter(|id| within(**id))
            .map(|id| (*id, app.core.measure(*id).unwrap()))
            .collect();
        icons.sort_by(|a, b| a.1.page.x.0.total_cmp(&b.1.page.x.0));
        assert_eq!(icons.len(), 2, "{label}: type glyph followed by brand");
        let glyph = icons[0].0;
        let brand = icons[1].0;
        assert_eq!(
            app.styles
                .get(&glyph)
                .is_some_and(|s| s.animation.is_some()),
            label == "terminal running",
            "{label}: the glyph itself is the light"
        );
        assert!(
            app.styles.get(&brand).is_none_or(|s| s.animation.is_none()),
            "{label}: the brand stays static"
        );
        let dots = app
            .styles
            .iter()
            .filter(|(id, _)| within(**id))
            .filter(|(id, _)| {
                app.core.measure(**id).is_some_and(|bounds| {
                    bounds.frame.size.width.0 == dimension::STATUS_DOT
                        && bounds.frame.size.height.0 == dimension::STATUS_DOT
                })
            })
            .count();
        assert_eq!(dots, 0, "{label}: no second light beside the glyph");
        let lit = app
            .styles
            .iter()
            .filter(|(id, style)| within(**id) && style.animation.is_some())
            .count();
        assert_eq!(
            lit,
            usize::from(label == "terminal running"),
            "{label}: only a running terminal animates"
        );
        // The glyph keeps the leading edge in every state, so a terminal tab
        // never shifts when its status changes.
        assert!(
            (icons[0].1.page.x.0 - app.core.measure(app.labels[label]).unwrap().page.x.0).abs()
                <= 0.5,
            "{label}: the glyph owns the leading edge"
        );
    }
}

#[test]
fn the_light_sits_on_its_mark_not_before_the_tab() {
    let app = MenuHarness::new(&Root::new::<MarksFixture>(|| ()), 400.0, 320.0);
    for label in ["native running", "native error"] {
        let root = app.labels[label];
        let within = |id: nsh_core::NodeId| {
            let mut node = id;
            while let Some(parent) = app.parents.get(&node) {
                if *parent == root {
                    return true;
                }
                node = *parent;
            }
            false
        };
        let dot = app
            .styles
            .iter()
            .filter(|(id, _)| within(**id))
            .filter(|(id, _)| {
                app.core.measure(**id).is_some_and(|bounds| {
                    bounds.frame.size.width.0 == dimension::STATUS_DOT
                        && bounds.frame.size.height.0 == dimension::STATUS_DOT
                })
            })
            .count();
        assert_eq!(dot, 1, "{label}: exactly one status dot");
        let brand = app
            .images
            .iter()
            .filter(|id| within(**id))
            .map(|id| app.core.measure(*id).unwrap())
            .max_by(|a, b| a.page.x.0.total_cmp(&b.page.x.0))
            .unwrap();
        let bounds = app.core.measure(root).unwrap();
        assert!(
            (brand.page.x.0 - bounds.page.x.0 - dimension::STATUS_DOT - dimension::TAB_STATUS_GAP)
                .abs()
                <= 0.5,
            "{label}: the light sits on the mark it reports on"
        );
    }
}
