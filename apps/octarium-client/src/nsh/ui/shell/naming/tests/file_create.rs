//! Mounted public toolbar and shared form over authenticated captured-lane IPC; native paint, focus
//! and IME remain separate gates.
mod lifecycle;
mod navigation;
mod receipts;
mod refresh;

use std::{
    cell::Cell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use octarium_ui_files::{FilesTreePath, TreeProjectionItem, TreeProjectionKey, TreeProjectionKind};
use octarium_wire::files::create::{
    OPERATION_FILE_CREATE, WireFileCreateAction, WireFileCreateRequest,
};

use super::*;
use crate::runtime::files::create::tests::{
    Harness as FilesHarness, MountedHarness, capture, captured, peer as files_peer, receipt,
};

thread_local! {
    static CONFIG: RefCell<Option<(Connection, crate::nsh::window::model::Model)>> = const { RefCell::new(None) };
}
fn root_key() -> TreeProjectionKey {
    TreeProjectionKey::Node(FilesTreePath::Root)
}
#[component]
fn FileFixture() -> impl IntoElement {
    let occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    let (connection, model) = CONFIG.with(|s| s.borrow_mut().take().unwrap());
    let state = ViewState::fixture(connection);
    state.model.set(model);
    STATE.with(|s| *s.borrow_mut() = Some(state.clone()));
    let trigger = element_ref();
    let open = state.clone();
    let drive = state.clone();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    provide_context(inline_file_create(state.clone(), copy.read_only()));
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .element_ref(&trigger)
                .accessibility_label("Prepare root")
                .on_press(move || {
                    open.prepare_file_name(capture(), root_key(), trigger)
                        .unwrap()
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Drive naming")
                .on_press(move || ACTION.with(|s| s.borrow_mut().take().unwrap())(drive.clone())),
        )
        .child(octarium_ui_files::view::files::files_panel(
            state.model,
            Rc::new(|_| Ok(())),
            Rc::new(|_, _| Ok(())),
            state.files_create_callback(),
            computed(|| true),
            copy.read_only(),
        ))
        .child(crate::nsh::ui::dock::confirmation::close(
            state.clone(),
            copy.read_only(),
        ))
        .child(text(move || {
            format!("native-occluded:{}", occlusion.blocked())
        }))
}
fn files_ui(h: FilesHarness, dark: bool) -> (MenuHarness, MountedHarness) {
    let mut model = h.model();
    model.files.tree = Some(TreeProjectionItem {
        key: root_key(),
        path: FilesTreePath::Root,
        name: "captured root".into(),
        kind: TreeProjectionKind::Directory,
        is_symlink: false,
        expanded: true,
        children: vec![],
    });
    let (connection, h) = h.detach();
    CONFIG.with(|s| *s.borrow_mut() = Some((connection, model.into())));
    let mut ui = MenuHarness::new(&Root::new::<FileFixture>(|| ()), 320.0, 700.0);
    ui.core.set_appearance(if dark {
        nsh_core::platform::Appearance::Dark
    } else {
        nsh_core::platform::Appearance::Light
    });
    ui.core.set_environment(nsh_core::element::Environment {
        dark,
        window: nsh_core::Size::new(px(320.0), px(700.0)),
        os: nsh_core::element::Os::MacOs,
        idiom: nsh_core::element::Idiom::Desktop,
        ..Default::default()
    });
    ui.settle();
    (ui, h)
}
fn until(ui: &mut MenuHarness, h: &mut MountedHarness, predicate: impl Fn(&MenuHarness) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.pump();
        run(ui, |state| state.poll_connection());
        if predicate(ui) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "mounted file form did not settle: {:?}",
            ui.texts.values().collect::<Vec<_>>()
        );
        thread::yield_now();
    }
}
fn ready(ui: &mut MenuHarness, h: &mut MountedHarness) {
    until(ui, h, |ui| {
        ui.texts
            .values()
            .any(|text| text.contains("original directory is captured"))
    });
}
fn submit(ui: &mut MenuHarness) {
    let input = *ui.inputs.keys().next().unwrap();
    assert!(ui.core.component_event(
        input,
        EventKind::SubmitEditing,
        &EventPayload::Text {
            text: "native event".into(),
            count: 2
        }
    ));
    ui.settle();
}

#[test]
fn context_create_survives_popup_disposal_and_preserves_the_exact_ime_name() {
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let captures = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let cc = captures.clone();
    let ec = executes.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match action.action {
            WireFileCreateAction::Capture {
                scope,
                parent_relative,
            } => {
                assert!(parent_relative.is_empty());
                cc.fetch_add(1, Ordering::SeqCst);
                entered.send(()).unwrap();
                released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                captured(scope)
            }
            WireFileCreateAction::Execute { intent, .. } => {
                assert_eq!(intent.to_api().unwrap().name, "  chosen 🐙.txt  ");
                ec.fetch_add(1, Ordering::SeqCst);
                receipt(intent)
            }
            _ => panic!("the form must not inspect or replay automatically"),
        })
    });
    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = files_ui(h, false);
    run(&mut ui, |state| {
        state.model.update(|model| {
            let path = FilesTreePath::entry("notes.txt").unwrap();
            model
                .files
                .tree
                .as_mut()
                .unwrap()
                .children
                .push(TreeProjectionItem {
                    key: TreeProjectionKey::Node(path.clone()),
                    path,
                    name: "notes.txt".into(),
                    kind: TreeProjectionKind::File,
                    is_symlink: false,
                    expanded: false,
                    children: vec![],
                });
        });
    });
    let toolbar = ui.labels["New file"];
    let row = *ui
        .labels
        .iter()
        .find(|(label, _)| label.contains("notes.txt"))
        .expect("file row label")
        .1;
    let host = std::iter::successors(Some(row), |id| ui.parents.get(id).copied())
        .find(|id| ui.context_hosts.contains(id))
        .expect("file row context menu");
    let event = nsh_core::ContextMenuEvent::new(
        nsh_core::Point::new(px(4.0), px(5.0)),
        nsh_core::Point::new(px(44.0), px(85.0)),
        Default::default(),
        Some(nsh_core::PointerType::Mouse),
    );
    ui.core.component_event(
        host,
        EventKind::ContextMenu,
        &EventPayload::ContextMenu(event),
    );
    ui.settle();
    assert_ne!(
        ui.labels["New file"], toolbar,
        "expected the context action"
    );
    ui.press("New file");
    clock.advance_to(clock.now() + Duration::from_millis(250));
    ui.settle();
    assert!(ui.modals.is_empty());
    assert!(ui.inputs.values().next().unwrap().editable);
    h.pump();
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(executes.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    ready(&mut ui, &mut h);
    let input = *ui.inputs.keys().next().unwrap();
    change(&mut ui, "  chosen 🐙.txt  ");
    composing(&mut ui, true);
    assert!(ui.inputs[&input].editable);
    assert!(ui.modals.is_empty());
    submit(&mut ui);
    h.pump();
    assert_eq!(executes.load(Ordering::SeqCst), 0);
    composing(&mut ui, false);
    submit(&mut ui);
    submit(&mut ui);
    until(&mut ui, &mut h, |ui| {
        ui.texts
            .values()
            .any(|t| t == "File creation is durably confirmed.")
    });
    assert!(!ui.inputs[&input].editable);
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
}

#[test]
fn dismissed_unsent_form_releases_its_slot_and_never_revokes_a_sibling() {
    let captures = Arc::new(AtomicUsize::new(0));
    let count = captures.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match action.action {
            WireFileCreateAction::Capture { scope, .. } => {
                count.fetch_add(1, Ordering::SeqCst);
                captured(scope)
            }
            _ => panic!("dismissing preparations must not Execute or Inspect"),
        })
    });
    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = files_ui(h, false);
    ui.press("Prepare root");
    ready(&mut ui, &mut h);
    let sibling = Rc::new(RefCell::new(None));
    let output = sibling.clone();
    run(&mut ui, move |state| {
        *output.borrow_mut() = Some(
            state
                .connection
                .as_ref()
                .unwrap()
                .prepare_file_root(capture())
                .unwrap(),
        )
    });
    let sibling = sibling.borrow_mut().take().unwrap();
    let old_input = *ui.inputs.keys().next().unwrap();
    ui.press("Dismiss");
    assert!(ui.modals.is_empty());
    assert_eq!(ui.focused, Some(ui.labels["Prepare root"]));
    // Keep the sibling queued until background cleanup releases the first
    // backend slot. Dismissal must not invalidate its foreground generation.
    let retired = Rc::new(Cell::new(false));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !retired.get() {
        let output = retired.clone();
        run(&mut ui, move |state| {
            state.poll_connection();
            output.set(state.file_creation.active().get_untracked().is_none());
        });
        assert!(
            Instant::now() < deadline,
            "unsent hidden form retained window custody"
        );
        thread::yield_now();
    }
    until(&mut ui, &mut h, |_| {
        sibling.progress().is_ok_and(|p| {
            p.is_some_and(|p| {
                p.phase == crate::runtime::files::create::coordinator::PreparationPhase::Ready
            })
        })
    });
    assert!(sibling.withdraw());
    until(&mut ui, &mut h, |_| {
        sibling.progress().is_ok_and(|p| {
            p.is_some_and(|p| {
                p.phase == crate::runtime::files::create::coordinator::PreparationPhase::Finished
            })
        })
    });
    run(&mut ui, |state| {
        assert!(
            state.file_creation.active().get_untracked().is_none(),
            "finished, unsent hidden forms must release window custody"
        )
    });
    ui.press("Prepare root");
    ready(&mut ui, &mut h);
    ui.core.component_event(
        old_input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "stale.rs".into(),
            count: 10,
        },
    );
    ui.core.component_event(
        old_input,
        EventKind::SubmitEditing,
        &EventPayload::Text {
            text: "stale.rs".into(),
            count: 10,
        },
    );
    ui.settle();
    run(&mut ui, |state| {
        assert_eq!(
            state
                .file_creation
                .active()
                .get_untracked()
                .unwrap()
                .value
                .get_untracked(),
            ""
        );
        state.dismiss_file_name();
    });
    assert_eq!(captures.load(Ordering::SeqCst), 3);
}

#[test]
fn a_hidden_original_retains_late_success_or_unknown_without_focus_or_replay() {
    for lost in [false, true] {
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let executes = Arc::new(AtomicUsize::new(0));
        let count = executes.clone();
        let peer = files_peer(Arc::default(), move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let action: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match action.action {
                WireFileCreateAction::Capture { scope, .. } => captured(scope),
                WireFileCreateAction::Execute { intent, .. } => {
                    count.fetch_add(1, Ordering::SeqCst);
                    entered.send(()).unwrap();
                    released
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                    if lost {
                        octarium_protocol::Outcome::Unknown {
                            reason: "receipt unavailable".into(),
                        }
                    } else {
                        receipt(intent)
                    }
                }
                _ => panic!("hiding and polling must not replay or inspect"),
            })
        });
        let mut h = FilesHarness::new();
        h.install(&peer);
        let (mut ui, mut h) = files_ui(h, false);
        ui.press("Prepare root");
        ready(&mut ui, &mut h);
        change(&mut ui, "new.rs");
        submit(&mut ui);
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        ui.press("Dismiss");
        run(&mut ui, |state| {
            state.model.update(|m| {
                m.request += 1;
                m.files.scope = None;
            });
        });
        let focus = ui.labels["Drive naming"];
        release.send(()).unwrap();
        let finished = Rc::new(Cell::new(false));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let done = finished.clone();
            run(&mut ui, move |state| {
                state.poll_connection();
                let file = state
                    .file_creation
                    .active()
                    .get_untracked()
                    .expect("an original stays retained after hiding");
                assert!(!file.visible.get_untracked());
                done.set(file.execution().is_some_and(|p| p.finished));
            });
            if finished.get() {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(ui.modals.is_empty());
        assert_eq!(ui.focused, Some(focus));
        run(&mut ui, move |state| {
            let file = state.file_creation.active().get_untracked().unwrap();
            assert!(file.execution().unwrap().original.is_some());
            assert!(
                state
                    .prepare_file_name(capture(), root_key(), element_ref())
                    .is_err()
            );
            // Consume any fixture publication before establishing the replacement
            // target. A restored fixture model must not make this pass by accident.
            state.poll_connection();
            state.model.update(|m| {
                m.request += 1;
                m.files.scope = None;
            });
            assert!(state.model.with_untracked(|m| m.files.scope.is_none()));
            let dismissed_token = file.token;
            assert!(!state.file_name_is_current(&dismissed_token));
            assert!(state.resume_file_name());
            assert!(
                !state.file_name_is_current(&dismissed_token),
                "resuming a receipt must not revive the dismissed file form's callbacks"
            );
            if state.file_name_is_current(&dismissed_token) {
                state.dismiss_file_name();
            }
            let current = state.file_creation.active().get_untracked().unwrap();
            assert!(state.file_name_is_current(&current.token));
            assert!(state.resume_file_name());
            assert!(
                state.file_name_is_current(&current.token),
                "an already visible receipt keeps its current callbacks"
            );
            state.poll_connection();
            state.poll_connection();
            assert!(state.model.with_untracked(|m| m.files.scope.is_none()));
            assert!(
                state.file_name_visible(),
                "explicit receipt inspection survives polling on a different foreground target"
            );
            batch(|| {
                state.dismiss_file_name();
                assert!(state.resume_file_name());
            });
            assert!(!state.file_name_is_current(&current.token));
        });
        assert_eq!(ui.inputs.len(), 1);
        assert!(ui.modals.is_empty());
        // The resumed presentation must mount live callbacks even when a batch
        // coalesces visible -> hidden -> visible into the same final boolean.
        let dismiss = ui.labels["Dismiss"];
        ui.press("Dismiss");
        assert!(ui.modals.is_empty());
        // The harness focuses the pressed control and retains its ID after
        // unmounting. Dismiss must not restore the stale original trigger.
        assert_eq!(ui.focused, Some(dismiss));
        assert_ne!(ui.focused, Some(ui.labels["Prepare root"]));
        assert_eq!(executes.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn target_replacement_retires_an_unsent_form_instead_of_reviving_it() {
    let captures = Arc::new(AtomicUsize::new(0));
    let count = captures.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match action.action {
            WireFileCreateAction::Capture { scope, .. } => {
                count.fetch_add(1, Ordering::SeqCst);
                captured(scope)
            }
            _ => panic!("stale form never executes"),
        })
    });
    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = files_ui(h, false);
    ui.press("Prepare root");
    ready(&mut ui, &mut h);
    run(&mut ui, |state| {
        state
            .model
            .update(|m| m.files.scope.as_mut().unwrap().incarnation += 1);
        state.poll_connection();
    });
    assert!(
        ui.modals.is_empty(),
        "an invalidated, unsent inline form must not obstruct the replacement"
    );
    run(&mut ui, |state| {
        assert!(
            !state.resume_file_name(),
            "a stale preparation cannot be resumed"
        )
    });
    let retired = Rc::new(Cell::new(false));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !retired.get() {
        h.pump();
        let output = retired.clone();
        run(&mut ui, move |state| {
            state.poll_connection();
            output.set(state.file_creation.active().get_untracked().is_none());
        });
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(captures.load(Ordering::SeqCst), 1);
}
