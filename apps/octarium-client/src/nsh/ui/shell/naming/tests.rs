//! The production dialog receives native input events; OS readback is a separate gate.
use crate::nsh::window::feature_states;
// mod arbitration;
// mod file_create;
// mod file_mutate;
// mod recovery;

use std::{cell::RefCell, rc::Rc};

use nsh_core::{EventKind, EventPayload, PayloadValue, element::Root};
use octarium_api::Command;
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;
use octarium_ui_window::menu::tests::MenuHarness;

use super::*;
use crate::runtime::{
    Connection,
    tests::rename::{Harness, model, peer, session_model, session_peer},
};

type Action = Box<dyn FnOnce(ViewState)>;
thread_local! {
    static CONNECTION: RefCell<Option<Connection>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<ViewState>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

#[component]
fn Fixture() -> impl IntoElement {
    naming_content()
}

fn naming_content() -> impl IntoElement {
    let occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    let state = ViewState::fixture(CONNECTION.with(|s| s.borrow_mut().take().unwrap()));
    let (mut model, capture) = model();
    let fixture = session_model();
    model.service = fixture.snapshot.service;
    let mut win_model: crate::nsh::window::model::Model = model.into();
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows = fixture.sessions;
            store.session_tabs = fixture.session_tabs;
        });
    }
    let session = fixture.capture;
    win_model.workspaces[0].title = "Old name 🐙".into();
    let mut duplicate = win_model.workspaces[0].clone();
    duplicate.key.workspace = octarium_domain::workspace::WorkspaceId::parse("duplicate").unwrap();
    duplicate.title = "Existing".into();
    win_model.selected = Some(duplicate.key.clone());
    win_model.workspaces.push(duplicate);
    state.model.set(win_model);
    let trigger = element_ref();
    let focus = trigger;
    let session_trigger = element_ref();
    let session_focus = session_trigger;
    let open = state.clone();
    let open_session = state.clone();
    let drive = state.clone();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    STATE.with(|s| *s.borrow_mut() = Some(state.clone()));
    view()
        .test_id("naming-window-content")
        .flex_col()
        .relative()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .element_ref(&trigger)
                .accessibility_label("Rename captured")
                .on_press(move || {
                    open.rename_workspace(
                        capture.request,
                        Some(capture.service.clone()),
                        capture.workspace.clone(),
                        focus,
                    )
                }),
        )
        .child(
            nsh_base::button()
                .element_ref(&session_trigger)
                .accessibility_label("Open session rename")
                .on_press(move || open_session.rename_session(session.clone(), session_focus)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Drive naming")
                .on_press(move || ACTION.with(|s| s.borrow_mut().take().unwrap())(drive.clone())),
        )
        .child(crate::nsh::ui::dock::confirmation::close(
            state.clone(),
            copy.read_only(),
        ))
        .child(naming(state, copy.read_only()))
        .child(text(move || {
            format!("native-occluded:{}", occlusion.blocked())
        }))
}

#[derive(Clone, PartialEq, Props)]
struct DesktopFixtureProps {
    width: f32,
}

#[component]
fn DesktopFixture(props: DesktopFixtureProps) -> impl IntoElement {
    nsh_core::element::desktop::window()
        .id("naming-test")
        .default_size(size(px(props.width), px(700.0)))
        .content(naming_content)
}

fn ui(harness: &mut Harness, width: f32, dark: bool) -> MenuHarness {
    mount(harness, width, dark, &Root::new::<Fixture>(|| ()))
}

fn mount(harness: &mut Harness, width: f32, dark: bool, root: &Root) -> MenuHarness {
    CONNECTION.with(|s| *s.borrow_mut() = Some(harness.detach()));
    let mut ui = MenuHarness::new(root, width, 700.0);
    ui.core.set_appearance(if dark {
        nsh_core::platform::Appearance::Dark
    } else {
        nsh_core::platform::Appearance::Light
    });
    ui.core.set_environment(nsh_core::element::Environment {
        dark,
        window: nsh_core::Size::new(px(width), px(700.0)),
        os: nsh_core::element::Os::MacOs,
        idiom: nsh_core::element::Idiom::Desktop,
        ..Default::default()
    });
    ui.settle();
    ui
}
fn run(ui: &mut MenuHarness, f: impl FnOnce(ViewState) + 'static) {
    // NSH catches event-handler panics. Carry assertions back to the Rust test
    // instead of letting its error boundary turn a failed assertion into a pass.
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    ACTION.with(|s| {
        *s.borrow_mut() = Some(Box::new(move |state| {
            *output.borrow_mut() = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                || f(state),
            )));
        }));
    });
    ui.press("Drive naming");
    let result = result.borrow_mut().take().expect("naming test action ran");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
fn change(ui: &mut MenuHarness, text: &str) {
    let input = *ui.inputs.keys().next().unwrap();
    assert!(ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: text.into(),
            count: 1
        }
    ));
    ui.settle();
}
fn composing(ui: &mut MenuHarness, value: bool) {
    let input = *ui.inputs.keys().next().unwrap();
    assert!(ui.core.component_event(
        input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(value)),
            (
                "text",
                PayloadValue::Str(if value { "拼" } else { "" }.into())
            )
        ])
    ));
    ui.settle();
}

#[test]
fn rename_rejects_ime_submit_and_cancel_restores_trigger_focus() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h, 320.0, false);
    assert!(
        ui.texts
            .values()
            .any(|text| text == "native-occluded:false")
    );
    ui.press("Rename captured");
    assert!(ui.texts.values().any(|text| text == "native-occluded:true"));
    let input = *ui.inputs.keys().next().unwrap();
    assert_eq!(ui.input_values[&input], "Old name 🐙");
    change(&mut ui, "Changed name");
    composing(&mut ui, true);
    assert!(
        ui.inputs[&input].editable,
        "marked text must stay in its native input"
    );
    assert!(ui.accessibility[&ui.labels["Save"]].state.disabled);
    assert!(ui.has_test_id("shared-naming-dialog"));
    assert!(
        ui.modals.is_empty(),
        "GPUI attaches a native modal outside the desktop window"
    );
    let backdrop = ui.test_ids["shared-naming-backdrop"];
    assert!(
        ui.core
            .component_event(backdrop, EventKind::Press, &EventPayload::None)
    );
    ui.settle();
    assert!(
        ui.has_test_id("shared-naming-dialog"),
        "the backdrop cannot dismiss marked text"
    );
    assert!(ui.core.component_event(
        input,
        EventKind::SubmitEditing,
        &EventPayload::Text {
            text: "拼".into(),
            count: 2
        }
    ));
    ui.settle();
    h.pump();
    run(&mut ui, |state| {
        assert_eq!(
            state.naming.get_untracked().unwrap().phase.get_untracked(),
            None
        )
    });
    composing(&mut ui, false);
    ui.key("escape");
    assert!(!ui.has_test_id("shared-naming-dialog"));
    assert!(
        ui.texts
            .values()
            .any(|text| text == "native-occluded:false")
    );
    assert_eq!(ui.focused, Some(ui.labels["Rename captured"]));
}

#[test]
fn rename_mounts_inside_the_explicit_window_and_covers_its_content() {
    for (width, dark) in [(320.0, false), (1180.0, true)] {
        let peer = peer(|_| None);
        let mut h = Harness::new(peer.control.clone());
        let mut ui = mount(
            &mut h,
            width,
            dark,
            &Root::new::<DesktopFixture>(move || DesktopFixtureProps { width }),
        );
        ui.press("Rename captured");
        let dialog = ui.test_ids["shared-naming-dialog"];
        let backdrop = ui.test_ids["shared-naming-backdrop"];
        let card = ui.test_ids["shared-naming-card"];
        let content = ui.test_ids["naming-window-content"];
        assert!(!ui.modals.contains_key(&dialog));
        let mut ancestor = dialog;
        while ancestor != content {
            ancestor = ui.parents[&ancestor];
        }
        let content_bounds = ui.core.measure(content).unwrap();
        let backdrop_bounds = ui.core.measure(backdrop).unwrap();
        let card_bounds = ui.core.measure(card).unwrap();
        assert!(content_bounds.frame.size.width.0 > 0.0);
        assert!(content_bounds.frame.size.height.0 > 0.0);
        assert_eq!(content_bounds.page, backdrop_bounds.page);
        assert_eq!(content_bounds.frame.size, backdrop_bounds.frame.size);
        assert!(card_bounds.frame.size.width.0 > 100.0);
        assert!(card_bounds.frame.size.width < backdrop_bounds.frame.size.width);
        assert!(card_bounds.frame.size.height < backdrop_bounds.frame.size.height);
        let window = std::iter::successors(Some(content), |id| ui.parents.get(id).copied())
            .find(|id| ui.modals.contains_key(id))
            .expect("explicit window root");
        let input = ui.test_ids["shared-name-input"];
        assert_eq!(ui.focused, Some(input));
        ui.key_in(window, "tab");
        assert_eq!(ui.focused, Some(ui.labels["Cancel"]));
        ui.key_in(window, "tab");
        assert_eq!(ui.focused, Some(ui.labels["Save"]));
        ui.key_in(window, "tab");
        assert_eq!(ui.focused, Some(input));
        ui.key_in(window, "shift+tab");
        assert_eq!(ui.focused, Some(ui.labels["Save"]));
        assert!(
            ui.core
                .component_event(backdrop, EventKind::Press, &EventPayload::None)
        );
        ui.settle();
        assert!(!ui.has_test_id("shared-naming-dialog"));
        assert_eq!(ui.focused, Some(ui.labels["Rename captured"]));
    }
}

#[test]
fn local_validation_distinguishes_duplicate_and_invalid_and_never_changes_selection() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h, 700.0, false);
    ui.press("Rename captured");
    assert!(ui.texts.values().any(|t| t == "New name"));
    let submit = |ui: &mut MenuHarness, name: &str| {
        let input = ui.test_ids["shared-name-input"];
        assert!(ui.core.component_event(
            input,
            EventKind::SubmitEditing,
            &EventPayload::Text {
                text: name.into(),
                count: 1
            },
        ));
        ui.settle();
    };
    for (name, error) in [
        (
            "existing",
            "A workspace with that name already exists in this project. Try a different name.",
        ),
        ("", "Enter a name before saving."),
    ] {
        change(&mut ui, name);
        assert!(!ui.texts.values().any(|t| t == error));
        assert!(ui.accessibility[&ui.labels["Save"]].state.disabled);
        submit(&mut ui, name);
        assert!(ui.texts.values().any(|t| t == error));
    }
    change(&mut ui, "  Trimmed name  ");
    assert!(!ui.accessibility[&ui.labels["Save"]].state.disabled);
    run(&mut ui, |state| {
        let model = state.model.get_untracked();
        assert_eq!(
            model.selected.as_ref().unwrap().workspace.as_str(),
            "duplicate"
        );
        assert_eq!(model.workspaces[0].title, "Old name 🐙");
        let target = state.naming.get_untracked().unwrap().capture.clone();
        let crate::nsh::window::rename::Target::Workspace(capture) = target else {
            panic!("workspace naming must retain its capture");
        };
        assert_eq!(capture.workspace.workspace.as_str(), "captured");
        state.cancel_name();
    });
}

#[test]
fn unresolved_observer_can_close_and_resume_without_replaying_or_stealing_focus_later() {
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    let calls = Arc::new(Mutex::new(0));
    let captured = calls.clone();
    let peer = peer(move |request| {
        if request.name.as_str() != octarium_wire::catalog::OPERATION_REGISTRY_COMMAND {
            return None;
        }
        *captured.lock().unwrap() += 1;
        Some(octarium_protocol::Outcome::Unknown {
            reason: "original ledger unavailable".into(),
        })
    });
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h, 700.0, false);
    ui.press("Rename captured");
    change(&mut ui, "New name");
    ui.press("Save");
    h.pump();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        h.pump();
        run(&mut ui, |state| state.poll_connection());
        if ui.labels.contains_key("Check save status")
            && ui
                .texts
                .values()
                .any(|t| t.contains("Check the status instead of saving again"))
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(3));
    }
    ui.press("Dismiss");
    assert!(ui.modals.is_empty());
    run(&mut ui, |state| {
        assert!(state.naming.get_untracked().is_some());
        let capture = model().1;
        assert!(!state.can_rename_workspace(
            capture.request,
            &Some(capture.service),
            &capture.workspace
        ));
        assert!(state.resume_name());
    });
    assert!(ui.has_test_id("shared-naming-dialog"));
    assert!(ui.accessibility[&ui.labels["Save"]].state.disabled);
    ui.press("Dismiss");
    run(&mut ui, |state| {
        state
            .model
            .set(crate::nsh::window::model::Model::connecting(2));
    });
    h.pump();
    assert_eq!(*calls.lock().unwrap(), 1);
    assert!(ui.modals.is_empty());
}

#[test]
fn session_form_keeps_composed_text_and_a_late_native_ack_hidden_without_optimism() {
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let (entered, arrived) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let released = Mutex::new(released);
    let peer = session_peer(move |request| {
        if request.name.as_str() != octarium_wire::catalog::OPERATION_COMMAND {
            return None;
        }
        let request: octarium_wire::catalog::WireCommandRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        captured
            .lock()
            .unwrap()
            .push(Command::try_from(request.command).unwrap());
        entered.send(()).unwrap();
        released.lock().unwrap().recv().unwrap();
        Some(octarium_protocol::Outcome::Completed {
            body: serde_json::to_value(octarium_wire::catalog::WireCommandResult::Applied {
                revision: 0,
            })
            .unwrap(),
        })
    });
    let mut harness = Harness::new(peer.control.clone());
    harness.install_session_observation();
    let mut ui = ui(&mut harness, 700.0, false);
    let session = session_model().capture;
    let workspace = session.session.workspace.clone();
    run(&mut ui, move |state| {
        state.model.update(|model| model.selected = Some(workspace));
    });
    ui.press("Open session rename");
    let input = *ui.inputs.keys().next().unwrap();
    assert_eq!(ui.input_values[&input], "Session A");
    let expected_workspace = session.session.workspace.clone();
    let expected_session = session.session.clone();
    run(&mut ui, move |state| {
        let naming = state.naming.get_untracked().unwrap();
        assert!(naming.visible.get_untracked());
        assert_eq!(naming.phase.get_untracked(), None);
        assert_eq!(
            state
                .model
                .with_untracked(|model| model.selected.clone().unwrap()),
            expected_workspace,
            "opening the form must not change the selected workspace"
        );
        let crate::nsh::window::rename::Target::Session(capture) = &naming.capture else {
            panic!("must retain the session capture");
        };
        assert_eq!(capture.session, expected_session);
        assert_eq!(
            feature_states()
                .sessions_store()
                .map(octarium_ui_sessions::store::rows)
                .unwrap_or_default()[0]
                .title,
            "Session A"
        );
    });
    composing(&mut ui, true);
    change(&mut ui, "拼");
    composing(&mut ui, false);
    assert_eq!(ui.input_values[&input], "拼");
    ui.press("Save");
    // A pending original freezes the form; a second confirm cannot admit a
    // duplicate mutation before the first receipt resolves.
    ui.press("Save");
    harness.pump();
    arrived
        .recv_timeout(Duration::from_secs(3))
        .expect("the original command reached the acquired lane");
    run(&mut ui, |state| {
        assert_eq!(
            state.naming.get_untracked().unwrap().phase.get_untracked(),
            Some(Phase::Pending)
        );
        assert_eq!(
            feature_states()
                .sessions_store()
                .map(octarium_ui_sessions::store::rows)
                .unwrap_or_default()[0]
                .title,
            "Session A",
            "no title changes before the native acknowledgement"
        );
    });
    ui.press("Dismiss");
    assert!(ui.modals.is_empty());
    release.send(()).unwrap();
    assert_eq!(ui.focused, Some(ui.labels["Open session rename"]));
    // Observation pumps below press this independent control. A hidden late
    // receipt must not steal focus back to the original rename trigger.
    ui.focus(ui.labels["Drive naming"]);
    let foreground = ui.focused;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        harness.pump();
        let complete = Rc::new(RefCell::new(false));
        let observed = complete.clone();
        run(&mut ui, move |state| {
            state.poll_connection();
            *observed.borrow_mut() = state.naming.with_untracked(|naming| naming.is_none());
        });
        if !ui.has_test_id("shared-naming-dialog") && *complete.borrow() {
            break;
        }
        assert!(Instant::now() < deadline, "late acknowledgement observed");
        std::thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(ui.focused, foreground);
    run(&mut ui, |state| {
        assert!(
            state.naming.get_untracked().is_none(),
            "a hidden late completion releases custody without reopening"
        );
        assert_eq!(
            feature_states()
                .sessions_store()
                .map(octarium_ui_sessions::store::rows)
                .unwrap_or_default()[0]
                .title,
            "Session A"
        );
    });
    let commands = calls.lock().unwrap();
    assert_eq!(commands.len(), 1, "a hidden observer never replays");
    match &commands[0] {
        Command::SetSessionTitle {
            session: sent,
            name,
        } => {
            assert_eq!(sent, &session.session);
            assert_eq!(name.as_deref(), Some("拼"));
        }
        other => panic!("unexpected command {other:?}"),
    }
}
