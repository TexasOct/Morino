//! Mounted production tab text; AppKit scroll/paint behavior is a separate gate.
use crate::nsh::window::feature_states;
use nsh_core::{ApproxTextEngine, Core, EllipsizeMode, MountItem, Points, Size, element::Root};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_sessions::reading::row::{RowRecord, SessionRow};
use octarium_ui_theme::style::dimension;
use octarium_ui_window::menu::tests::MenuHarness;

use crate::nsh::ui::dock::tabs::tests::*;

const LONG_TITLE: &str =
    "Long session title — 中英文标题 must retain its beginning and ellipsize at the tail";

fn long_title_state() -> ViewState {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let key = key("long-title");
    state
        .model
        .update(|model| model.selected = Some(key.workspace.clone()));
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows = vec![SessionRow::from_record(RowRecord {
                reading_namespace: 0,
                key: key.clone(),
                title: LONG_TITLE.into(),
                state: octarium_domain::RuntimeState::Dormant,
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
            })];
        });
    }
    state.selected.set(Some(key));
    state.primary_surface.set(true);
    state
}

#[component]
fn LongTitleFixture() -> impl IntoElement {
    let state = long_title_state();
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    view()
        .w(px(620.0))
        .h(px(dimension::PANE_HEADER))
        .child(tabs(
            state,
            layout,
            pane,
            computed(|| true),
            copy.read_only(),
        ))
}

#[component]
fn CompactLongTitleFixture() -> impl IntoElement {
    let state = long_title_state();
    let layout = Layout::new(&state, &Pane::new(&state));
    layout.navigation_overlay_open.set(false);
    let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("test".into()));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    crate::nsh::ui::shell::titlebar::titlebar(state, layout, settings, copy.read_only())
}

#[test]
fn compact_shell_constrains_long_session_title_to_a_single_line() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let size = Size::new(Points(320.0), Points(700.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<CompactLongTitleFixture>(|| ()));
    let mut title = None;
    for _ in 0..8 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::Text { id, text, .. } = item
                    && text.text == LONG_TITLE
                {
                    title = Some((id, text));
                }
            }
        }
    }
    let (id, text) = title.expect("the selected session title is mounted in the compact header");
    assert_eq!((text.max_lines, text.ellipsize), (1, EllipsizeMode::Tail));
    let bounds = core.measure(id).expect("the title has a layout frame");
    assert!(bounds.frame.size.width > Points(0.0));
    assert!(bounds.page.x + bounds.frame.size.width <= size.width);
}

#[component]
fn BrowserDockFixture() -> impl IntoElement {
    use crate::nsh::ui::notifications::Notifications;
    use octarium_ui_browser::view::{BrowserFeedback, links::Links};

    let state = long_title_state();
    state.model.update(|model| {
        model.status = crate::nsh::window::model::Status::Observing;
        model.connected = true;
        model.service = model.selected.as_ref().map(|key| octarium_api::ServiceId {
            backend: key.backend.clone(),
            epoch: 1,
        });
    });
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only();
    octarium_ui_theme::occlusion::Occlusion::install();
    let links = Links::install();
    let notifications = Notifications::new();
    provide_context(notifications);
    state.set_link_feedback(Rc::new(move |message, level| {
        notifications.publish_at(message, level);
    }));
    provide_context(BrowserFeedback(Rc::new(move |message, level| {
        notifications.publish_at(message, level);
    })));
    view()
        .h_full()
        .child(super::super::super::card::pane_card(
            state.clone(),
            layout,
            pane,
            (computed(|| true), computed(|| true)),
            computed(|| None),
            copy,
        ))
        .child(links.modal(state.browser_api(), copy))
        .child(notifications.host(copy))
}

#[test]
fn browser_opened_from_the_dock_explains_when_no_webview_is_available() {
    let mut app =
        MenuHarness::without_motion(&Root::new::<BrowserDockFixture>(|| ()), 620.0, 400.0);
    app.core.set_environment(nsh_core::element::Environment {
        window: Size::new(Points(620.0), Points(400.0)),
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        reduce_motion: true,
        web_views: false,
        ..Default::default()
    });
    app.press("New tab");
    app.press("Open browser tab");
    assert!(
        app.texts
            .values()
            .any(|s| s == "The browser is unavailable in this client.")
    );
    assert!(app.accessibility[&app.labels["Reload page"]].state.disabled);
}

#[test]
fn browser_toolbar_wraps_in_narrow_panes_and_uses_touch_targets() {
    use nsh_core::platform::{Idiom, Os};

    for (width, os, idiom, wraps, size) in [
        (620.0, Os::MacOs, Idiom::Desktop, false, 24.0),
        (260.0, Os::MacOs, Idiom::Desktop, true, 24.0),
        (320.0, Os::Ios, Idiom::Phone, true, 44.0),
    ] {
        let mut app =
            MenuHarness::without_motion(&Root::new::<BrowserDockFixture>(|| ()), width, 420.0);
        app.core.set_environment(nsh_core::element::Environment {
            window: Size::new(Points(width), Points(420.0)),
            os,
            idiom,
            reduce_motion: true,
            web_views: false,
            ..Default::default()
        });
        app.press("New tab");
        app.press("Open browser tab");
        let frame = |label| app.frames[&app.labels[label]];
        let back = frame("Go back");
        let forward = frame("Go forward");
        let address = frame("Enter an HTTP or HTTPS address");
        let mid_y = |bounds: Bounds<Points>| bounds.origin.y.0 + bounds.size.height.0 / 2.0;
        assert_eq!(back.size.width.0, size);
        assert_eq!(back.size.height.0, size);
        assert!(forward.origin.x.0 > back.origin.x.0);
        assert_eq!(mid_y(back), mid_y(forward));
        if wraps {
            assert!(
                address.origin.y.0 >= back.origin.y.0 + back.size.height.0,
                "{width}pt toolbar should wrap: back {back:?}, address {address:?}"
            );
        } else {
            assert!(
                address.origin.x.0 >= forward.origin.x.0 + forward.size.width.0
                    && address.origin.y.0 < back.origin.y.0 + back.size.height.0
                    && back.origin.y.0 < address.origin.y.0 + address.size.height.0,
                "{width}pt toolbar should fit in one row: back {back:?}, address {address:?}"
            );
        }
        assert!(address.origin.x.0 + address.size.width.0 <= width);
        if idiom == Idiom::Phone {
            assert!(address.size.height.0 >= size);
        }
    }
}

#[test]
fn browser_invalid_address_uses_the_window_error_toast() {
    use nsh_core::{EventKind, EventPayload};

    let mut app =
        MenuHarness::without_motion(&Root::new::<BrowserDockFixture>(|| ()), 620.0, 400.0);
    app.press("New tab");
    app.press("Open browser tab");
    let address = app.labels["Enter an HTTP or HTTPS address"];
    app.focus(address);
    for (kind, count) in [(EventKind::ChangeText, 1), (EventKind::SubmitEditing, 2)] {
        assert!(app.core.component_event(
            address,
            kind,
            &EventPayload::Text {
                text: "not a URL".into(),
                count,
            },
        ));
        app.settle();
    }
    assert!(app.test_ids.contains_key("toast-level-error"));
    assert!(
        app.texts
            .values()
            .any(|s| { s == "Enter a valid HTTP or HTTPS address without embedded credentials." })
    );
}

#[test]
fn browser_workspace_links_use_the_window_dialog_when_no_lane_is_available() {
    let mut app =
        MenuHarness::without_motion(&Root::new::<BrowserDockFixture>(|| ()), 620.0, 400.0);
    app.press("New tab");
    app.press("Open browser tab");
    let trigger = app.labels["Workspace links"];
    app.focus(trigger);
    app.key("enter");
    assert!(
        app.accessibility
            .values()
            .any(|a| a.role == AccessibilityRole::Dialog)
    );
    assert!(app.texts.values().any(|s| {
        s == "Could not read workspace links. An authenticated connection is required."
    }));
    app.key("escape");
    assert!(
        !app.accessibility
            .values()
            .any(|a| a.role == AccessibilityRole::Dialog)
    );
    assert_eq!(app.focused, Some(trigger));
}

#[test]
fn creation_commands_are_in_custom_plus_not_the_options_menu() {
    let mut app = MenuHarness::without_motion(&Root::new::<LongTitleFixture>(|| ()), 620.0, 400.0);
    for (label, creation) in [("New tab", true), ("Panel options", false)] {
        app.press(label);
        assert!(app.has_menu(), "{label} mounts an app-rendered menu");
        app.assert_menu_fully_expanded();
        let labels = app.menu_items();
        if creation {
            assert_eq!(
                labels,
                [
                    "Create session",
                    "Open terminal tab",
                    "Open browser tab",
                    "Terminal profiles",
                    "Antigravity",
                    "Claude Code",
                    "Codex",
                    "Cursor",
                    "Factory Droid",
                    "GitHub Copilot",
                    "Kilo Code",
                    "OpenCode",
                    "Pi"
                ]
                .into_iter()
                .map(str::to_owned)
                .collect()
            );
            assert!(
                app.accessibility[&app.labels["Terminal profiles"]]
                    .state
                    .disabled
            );
        } else {
            // Keep the shared inventory stable; this unavailable fixture
            // cannot admit any of its captured-resource transactions.
            assert_eq!(
                labels,
                [
                    "Close current tab",
                    "Rename…",
                    "Move tab into a new pane on the left",
                    "Move tab into a new pane on the right",
                    "Move tab into a new pane above",
                    "Move tab into a new pane below",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            );
            for label in &labels {
                assert!(app.accessibility[&app.labels[label]].state.disabled);
            }
            assert!(!labels.contains(LONG_TITLE));
            for action in &labels {
                assert_eq!(
                    app.accessibility[&app.labels[action]].role,
                    AccessibilityRole::Menuitem,
                    "options contains commands, not tab choices"
                );
            }
            assert!(!labels.contains("Create session"));
            assert!(!labels.contains("Open terminal tab"));
            assert!(!labels.contains("Claude Code"));
        }
        for label in labels {
            assert_eq!(
                app.image_count(app.labels[&label]),
                2,
                "{label} has a leading icon and trailing check slot"
            );
        }
        assert_eq!(
            app.accessibility[&app.labels[label]].state.expanded,
            Some(true)
        );
        app.key("escape");
        assert!(!app.has_menu());
        assert_eq!(app.focused, Some(app.labels[label]));
    }
}

#[test]
fn agent_commands_draw_the_existing_official_brand_marks() {
    use nsh_core::Color;

    let mut app = MenuHarness::new(&Root::new::<LongTitleFixture>(|| ()), 620.0, 400.0);
    app.press("New tab");
    assert_eq!(
        app.icon_fills(app.labels["Claude Code"]),
        [Color(0xd97757ff)]
    );
    let mut pi = vec![Color(0xf09082ff), Color(0x4d9abfff), Color(0xf1be58ff)];
    pi.sort_by_key(|color| color.0);
    assert_eq!(app.icon_fills(app.labels["Pi"]), pi);
    let codex = app.icon_fills(app.labels["Codex"]);
    let opencode = app.icon_fills(app.labels["OpenCode"]);
    assert_eq!(codex.len(), 1, "Codex draws the filled OpenAI mark");
    assert_eq!(
        opencode,
        [codex[0], codex[0]],
        "OpenCode has two filled paths"
    );
    assert!(app.icon_fills(app.labels["Open terminal tab"]).is_empty());
}

#[test]
fn fixed_panel_menus_expand_to_natural_height_without_scrolling() {
    for label in ["New tab", "Panel options"] {
        let mut natural_height = None::<f32>;
        for height in [400.0, 180.0, 50.0] {
            let mut app =
                MenuHarness::without_motion(&Root::new::<LongTitleFixture>(|| ()), 390.0, height);
            app.press(label);
            assert!(app.has_menu());
            app.assert_menu_fully_expanded();
            let menu = *app
                .accessibility
                .iter()
                .find(|(_, a)| a.role == AccessibilityRole::Menu)
                .unwrap()
                .0;
            let bounds = app.core.measure(menu).unwrap();
            assert!(
                bounds.frame.size.width.0 <= dimension::COMPOSER_POPUP_MAX + 0.5,
                "panel menus retain the compact shared width: {bounds:?}"
            );
            assert!(bounds.page.x.0 >= 0.0, "{bounds:?}");
            assert!(
                bounds.page.x.0 + bounds.frame.size.width.0 <= 390.5,
                "{bounds:?}"
            );
            if let Some(natural) = natural_height {
                assert!(
                    (bounds.frame.size.height.0 - natural).abs() <= 0.5,
                    "short windows must not cap fixed command menus: {bounds:?}, {natural}"
                );
            } else {
                natural_height = Some(bounds.frame.size.height.0);
            }
            if label == "New tab" && height == 180.0 {
                assert!(
                    bounds.frame.size.height.0 > height,
                    "full command inventory takes precedence over the window-height cap"
                );
            }
            app.key("end");
            app.assert_menu_fully_expanded();
            app.key("home");
            app.assert_menu_fully_expanded();
            app.key("escape");
            assert!(!app.has_menu());
            assert_eq!(app.focused, Some(app.labels[label]));
        }
    }
}

#[test]
fn long_production_tab_has_one_tail_ellipsized_line_and_full_accessible_names() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let size = Size::new(Points(620.0), Points(120.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<LongTitleFixture>(|| ()));
    let mut title = None;
    let mut title_id = None;
    let mut tab_id = None;
    let mut close_id = None;
    let mut parents = std::collections::HashMap::new();
    let mut tab_name = false;
    let mut close_name = false;
    for _ in 0..16 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else {
            continue;
        };
        for item in batch.items {
            match item {
                MountItem::Text { id, text, .. } if text.text == LONG_TITLE => {
                    title_id = Some(id);
                    title = Some(text);
                }
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(child, parent);
                }
                MountItem::ViewProps { id, props, .. } => {
                    if let Some(label) = props.accessibility.label {
                        if label.starts_with("Open session ") && label.contains(LONG_TITLE) {
                            tab_name = true;
                            tab_id = Some(id);
                        }
                        if label.starts_with("Close ") && label.contains(LONG_TITLE) {
                            close_name = true;
                            close_id = Some(id);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let title = title.expect("the production tab title must be mounted");
    assert_eq!(
        (title.max_lines, title.ellipsize, title.no_wrap),
        (1, EllipsizeMode::Tail, false),
        "long tab text must explicitly request one line and tail ellipsis"
    );
    assert!(tab_name, "tab accessibility keeps the full session title");
    assert!(close_name, "the sibling close keeps the full session title");

    let title = core.measure(title_id.unwrap()).unwrap();
    let tab = core.measure(tab_id.unwrap()).unwrap();
    let close_id = close_id.unwrap();
    let close = core.measure(close_id).unwrap();
    // close -> absolute overlay -> tab row (the row owns TAB_MAX and the surface)
    let composite = core.measure(parents[&parents[&close_id]]).unwrap();
    assert!(
        title.page.x.0 >= tab.page.x.0 - 0.5,
        "long title starts outside its native tab button: title={title:?}, tab={tab:?}"
    );
    assert!(
        title.page.x.0 + title.frame.size.width.0 <= tab.page.x.0 + tab.frame.size.width.0 + 0.5,
        "native title width must shrink inside the real button"
    );
    assert!(
        composite.frame.size.width.0 <= dimension::TAB_MAX + 0.5,
        "TAB_MAX bounds the complete tab plus its sibling close, not the title button alone"
    );
    assert!(close.frame.size.width.0 >= dimension::TAB_CLOSE_TARGET - 0.5);
    assert!((tab.page.x.0 - composite.page.x.0 - dimension::BORDER).abs() <= 0.5);
    assert!(
        close.page.x.0 + close.frame.size.width.0 <= tab.page.x.0 + tab.frame.size.width.0 + 0.5,
        "close overlays the tab instead of extending the composite"
    );
    assert!(
        (composite.page.x.0 + composite.frame.size.width.0
            - close.page.x.0
            - close.frame.size.width.0
            - dimension::TAB_CLOSE_INSET
            - dimension::BORDER)
            .abs()
            <= 0.5,
        "sibling close has an explicit right inset inside the selected surface"
    );
    for control in [&tab, &close] {
        assert!(
            (control.page.y.0 + control.frame.size.height.0 / 2.0
                - composite.page.y.0
                - composite.frame.size.height.0 / 2.0)
                .abs()
                <= 0.5,
            "tab and close share a vertical center"
        );
    }
    assert!(
        close.page.x.0 + close.frame.size.width.0
            <= composite.page.x.0 + composite.frame.size.width.0 + 0.5,
        "close remains fully inside the complete tab"
    );

    // Hovering either the composite or its tab button must not unfold the
    // complete conversation title over adjacent panes. AX keeps the full name.
    for target in [parents[&close_id], tab_id.unwrap()] {
        core.component_event(
            target,
            nsh_core::EventKind::MouseEnter,
            &nsh_core::EventPayload::Mouse(nsh_core::MouseEvent::default()),
        );
        clock.advance_to(nsh_core::time::now() + std::time::Duration::from_secs(1));
        for _ in 0..16 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                assert!(
                    !batch.items.iter().any(|item| matches!(item,
                        MountItem::Text { text, .. } if text.text.contains(LONG_TITLE))),
                    "hover must not mount a duplicate full-title tooltip"
                );
            }
        }
    }
}
