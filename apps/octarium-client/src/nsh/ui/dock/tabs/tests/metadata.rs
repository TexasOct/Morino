//! Exact request-keyed shell metadata -> mounted tabs, without provider processes.
use std::sync::Arc;

use nsh_core::element::Root;
use octarium_api::terminal_agents::TerminalAgentCoverage;
use octarium_api::terminal_agents::TerminalAgentLifecycle;
use octarium_api::terminal_agents::TerminalAgentRunId;
use octarium_api::terminal_agents::TerminalAgentSnapshot;
use octarium_api::terminal_agents::TerminalAgentWork;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_ui_terminal::view::{TerminalActions, TerminalTabState};
use octarium_ui_theme::style::dimension;

use super::*;
use octarium_ui_window::menu::tests::MenuHarness;

fn observed(name: &str, kind: TerminalAgentKind) -> Arc<TerminalAgentSnapshot> {
    let workspace = key("metadata").workspace;
    let mut snapshot = TerminalAgentSnapshot::starting(
        TerminalAgentRunId::new(
            ServiceId {
                backend: workspace.backend.clone(),
                epoch: 1,
            },
            WorkspaceTerminalId::new(),
            1,
        ),
        workspace,
        kind,
    );
    snapshot.session_name = Some(name.into());
    snapshot.lifecycle = TerminalAgentLifecycle::Alive;
    snapshot.coverage = TerminalAgentCoverage::Healthy;
    snapshot.work = TerminalAgentWork::Working;
    Arc::new(snapshot)
}
#[component]
fn MetadataFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    state
        .model
        .update(|model| model.selected = Some(key("metadata").workspace));
    let right = state
        .split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal)
        .unwrap();
    let first = signal(None);
    let lifecycle = signal(TerminalTabState::Running);
    let second = signal(Some(observed("sibling shell", TerminalAgentKind::Pi)));
    let no = computed(|| false);
    let noop: Rc<dyn Fn()> = Rc::new(|| {});
    for (request, source) in [(10, first), (20, second)] {
        feature_states()
            .terminal()
            .mounts()
            .projections_for_test()
            .update(|projections| {
                projections.insert(
                    request,
                    octarium_ui_terminal::view::TabProjection {
                        request,
                        workspace: state.model.with(|model| model.selected.clone()).unwrap(),
                        state: computed(move || {
                            if request == 10 {
                                lifecycle.get()
                            } else {
                                TerminalTabState::Running
                            }
                        }),
                        agent_kind: None,
                        agent: computed(move || source.get()),
                        program_status: None,
                        actions: TerminalActions {
                            can_launch: no,
                            can_attach: no,
                            can_close: no,
                            confirmation_open: no,
                            close_decision: computed(|| None),
                            can_confirm_close: no,
                            can_cancel_close: no,
                            confirm_close: noop.clone(),
                            cancel_close: noop.clone(),
                            launch: noop.clone(),
                            attach: noop.clone(),
                            close: noop.clone(),
                        },
                    },
                );
            });
    }
    let left = state.for_leaf(0);
    let right = state.for_leaf(right.0);
    let left_pane = Pane::new(&left);
    left_pane.open_terminal_binding(10);
    let right_pane = Pane::new(&right);
    right_pane.open_terminal_binding(20);
    left.activate();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w(px(620.0))
        .child(tabs(
            left.clone(),
            Layout::new(&left, &left_pane),
            left_pane,
            computed(|| true),
            copy.read_only(),
        ))
        .child(tabs(
            right.clone(),
            Layout::new(&right, &right_pane),
            right_pane,
            computed(|| true),
            copy.read_only(),
        ))
        .child(view().label("configure agent profile").on_press({
            let state = state.clone();
            move || {
                feature_states()
                    .terminal()
                    .mounts()
                    .projections_for_test()
                    .update(|projections| {
                        projections.get_mut(&10).unwrap().agent_kind = Some(TerminalAgentKind::Pi);
                    });
            }
        }))
        .child(view().label("remove agent profile").on_press(move || {
            feature_states()
                .terminal()
                .mounts()
                .projections_for_test()
                .update(|projections| {
                    projections.get_mut(&10).unwrap().agent_kind = None;
                });
        }))
        .child(view().label("terminal exited").on_press(move || {
            lifecycle.set(TerminalTabState::Exited);
        }))
        .child(
            view()
                .label("terminal observation failed")
                .on_press(move || {
                    lifecycle.set(TerminalTabState::Failed);
                }),
        )
        .child(view().label("observe shell agent").on_press(move || {
            first.set(Some(observed(
                "shell agent session",
                TerminalAgentKind::ClaudeCode,
            )))
        }))
        .child(
            view()
                .label("observe matching shell agent")
                .on_press(move || {
                    second.set(Some(observed(
                        "shell agent session",
                        TerminalAgentKind::ClaudeCode,
                    )))
                }),
        )
        .child(view().label("rename shell agent").on_press(move || {
            first.set(Some(observed(
                "renamed shell session",
                TerminalAgentKind::Codex,
            )))
        }))
        .child(view().label("degrade shell agent").on_press(move || {
            first.update(|value| {
                let snapshot = Arc::make_mut(value.as_mut().unwrap());
                snapshot.coverage = TerminalAgentCoverage::Disconnected;
            })
        }))
        .child(
            view()
                .label("clear shell agent")
                .on_press(move || first.set(None)),
        )
}
fn terminal_tab(app: &MenuHarness, title: &str) -> (String, nsh_core::NodeId) {
    app.labels
        .iter()
        .find(|(label, id)| {
            label.starts_with(&format!("{title} · "))
                && app
                    .accessibility
                    .get(id)
                    .is_some_and(|a| a.role == AccessibilityRole::Tab)
        })
        .map(|(label, id)| (label.clone(), *id))
        .unwrap_or_else(|| panic!("missing tab {title}: {:?}", app.labels))
}
#[test]
fn terminal_tabs_render_only_the_title_and_keep_status_in_accessibility() {
    use std::collections::HashMap;

    use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, Points, Size};

    let size = Size::new(Points(620.0), Points(400.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MetadataFixture>(|| ()));
    let mut labels = HashMap::<nsh_core::NodeId, String>::new();
    let mut parents = HashMap::new();
    let mut texts = HashMap::new();
    for (action, title) in [
        (None, "Terminal"),
        (Some("configure agent profile"), "Terminal"),
        (Some("observe shell agent"), "shell agent session"),
        (Some("degrade shell agent"), "shell agent session"),
        (Some("clear shell agent"), "Terminal"),
        (Some("terminal exited"), "Pi"),
        (Some("terminal observation failed"), "Pi"),
    ] {
        if let Some(action) = action {
            let id = *labels
                .iter()
                .find(|(_, label)| label.as_str() == action)
                .expect("fixture action must be mounted")
                .0;
            assert!(core.component_event(id, EventKind::Press, &EventPayload::None));
        }
        for _ in 0..24 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::Text { id, text, .. } => {
                        texts.insert(id, text.text.to_string());
                    }
                    MountItem::Insert { parent, child, .. } => {
                        parents.insert(child, parent);
                    }
                    MountItem::ViewProps { id, props, .. } => {
                        labels.remove(&id);
                        if let Some(label) = props.accessibility.label {
                            labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::AccessibilityLabel { id, label } => {
                        labels.remove(&id);
                        if let Some(label) = label {
                            labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::Delete { id } => {
                        texts.remove(&id);
                        labels.remove(&id);
                        parents.remove(&id);
                    }
                    _ => {}
                }
            }
        }
        for title in [title, "sibling shell"] {
            let prefix = format!("{title} · ");
            let (tab, label) = labels
                .iter()
                .find(|(_, label)| label.starts_with(&prefix))
                .expect("terminal accessibility keeps its title and status");
            assert!(label.len() > prefix.len(), "status remains accessible");
            let width = core.measure(*tab).unwrap().frame.size.width.0;
            assert!(
                width >= dimension::TAB_MIN - 0.5,
                "terminal tab {title} has a {width}-point click target"
            );
            let visible: Vec<_> = texts
                .iter()
                .filter(|(id, _)| {
                    let mut node = **id;
                    while let Some(parent) = parents.get(&node) {
                        if parent == tab {
                            return true;
                        }
                        node = *parent;
                    }
                    false
                })
                .map(|(_, text)| text.as_str())
                .collect();
            assert_eq!(visible, [title], "no visible status text after {action:?}");
        }
    }
}

#[test]
fn profile_tabs_follow_observed_agents_and_restore_the_shell_title() {
    let mut app = MenuHarness::new(&Root::new::<MetadataFixture>(|| ()), 620.0, 400.0);
    let original = terminal_tab(&app, "Terminal").1;
    let sibling = terminal_tab(&app, "sibling shell");
    app.press("configure agent profile");
    let profile = terminal_tab(&app, "Terminal");
    assert_eq!(
        profile.1, original,
        "profile intent must not replace the tab"
    );
    let mut copy = I18n::new(octarium_domain::settings::locale::SupportedLocale::EnUs);
    assert_eq!(
        profile.0,
        format!("Terminal · {}", copy.tr(MessageId::TerminalRunning, &[]))
    );

    app.press("observe shell agent");
    let observed = terminal_tab(&app, "shell agent session");
    assert_eq!(observed.1, original);
    let brand = app.icon_fills(original);
    let frame = app.frames[&original];
    assert_eq!(app.image_count(original), 2);
    app.press("remove agent profile");
    assert_eq!(terminal_tab(&app, "shell agent session"), observed);
    assert_eq!(app.icon_fills(original), brand);
    assert_eq!(app.frames[&original], frame);
    app.press("configure agent profile");
    assert_eq!(terminal_tab(&app, "shell agent session"), observed);
    assert_eq!(
        app.icon_fills(original),
        brand,
        "observation overrides profile kind"
    );
    assert_eq!(app.frames[&original], frame);
    assert_eq!(terminal_tab(&app, "sibling shell"), sibling);

    app.press("clear shell agent");
    assert_eq!(terminal_tab(&app, "Terminal").1, original);
    for (action, status) in [
        ("terminal exited", MessageId::TerminalExited),
        (
            "terminal observation failed",
            MessageId::TerminalObservationFailed,
        ),
    ] {
        app.press(action);
        assert_eq!(
            terminal_tab(&app, "Pi"),
            (format!("Pi · {}", copy.tr(status, &[])), original),
            "intent must preserve product identity without hiding terminal failure/exit"
        );
    }
    assert_eq!(terminal_tab(&app, "sibling shell"), sibling);
    app.press("remove agent profile");
    assert_eq!(terminal_tab(&app, "Terminal").1, original);

    // Compare two distinct request-keyed tabs with equivalent observations,
    // rather than only changing the intent on one retained tab.
    app.press("configure agent profile");
    app.press("observe shell agent");
    app.press("observe matching shell agent");
    assert_eq!(
        app.accessibility[&original].label,
        app.accessibility[&sibling.1].label
    );
    assert_eq!(app.icon_fills(original), app.icon_fills(sibling.1));
    assert_eq!(app.image_count(original), app.image_count(sibling.1));
    assert_eq!(
        app.frames[&original].size, app.frames[&sibling.1].size,
        "profile and ordinary-shell tabs use the same layout"
    );
}

#[test]
fn shell_agent_updates_only_its_exact_mounted_pane_and_clear_restores_terminal() {
    let mut app = MenuHarness::new(&Root::new::<MetadataFixture>(|| ()), 620.0, 400.0);
    let original = terminal_tab(&app, "Terminal").1;
    let sibling = terminal_tab(&app, "sibling shell");
    assert_eq!(
        app.image_count(original),
        1,
        "plain terminal has only its terminal glyph"
    );
    app.press("observe shell agent");
    let first = terminal_tab(&app, "shell agent session");
    assert_eq!(first.1, original, "same retained request-keyed tab");
    assert_eq!(
        app.image_count(first.1),
        2,
        "agent mark follows the persistent terminal glyph"
    );
    assert_ne!(
        app.icon_fills(first.1),
        app.icon_fills(sibling.1),
        "agent-specific brand"
    );
    assert_eq!(terminal_tab(&app, "sibling shell"), sibling);
    app.press("rename shell agent");
    assert_eq!(terminal_tab(&app, "renamed shell session").1, original);
    assert!(
        !app.labels
            .keys()
            .any(|label| label.starts_with("shell agent session · "))
    );
    app.press("degrade shell agent");
    let mut copy = I18n::new(octarium_domain::settings::locale::SupportedLocale::EnUs);
    let degraded = terminal_tab(&app, "renamed shell session").0;
    assert!(degraded.contains(&copy.tr(MessageId::TerminalAgentUnknown, &[])));
    assert!(degraded.contains(&copy.tr(MessageId::TerminalAgentDisconnected, &[])));
    assert_eq!(terminal_tab(&app, "sibling shell"), sibling);
    app.press("clear shell agent");
    assert_eq!(terminal_tab(&app, "Terminal").1, original);
    assert_eq!(
        app.image_count(original),
        1,
        "clearing keeps the terminal glyph"
    );
    assert_eq!(terminal_tab(&app, "sibling shell"), sibling);
}
