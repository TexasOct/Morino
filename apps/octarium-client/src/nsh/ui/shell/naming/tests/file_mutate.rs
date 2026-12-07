use std::{
    cell::Cell,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use octarium_protocol::Outcome;
use octarium_ui_files::{
    FilesTreePath, TreeProjectionItem, TreeProjectionKey, TreeProjectionKind,
    view::files::ResourceTarget,
};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::{
        OPERATION_FILE_ACCESS, WireFileAccess, WireFileFailure, WireFileOperation, WireFileReply,
        WireFileValue,
    },
    ids::WirePath,
};

use super::*;
use crate::runtime::tests::files_create::{
    Harness as FilesHarness, MountedHarness, peer as files_peer,
};

thread_local! {
    static CONFIG: RefCell<Option<(Connection, crate::nsh::window::model::Model)>> = const { RefCell::new(None) };
}

fn root_key() -> TreeProjectionKey {
    TreeProjectionKey::Node(FilesTreePath::Root)
}

#[component]
fn MutateFixture() -> impl IntoElement {
    let _occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    let (connection, model) = CONFIG.with(|s| s.borrow_mut().take().unwrap());
    let state = ViewState::fixture(connection);
    state.model.set(model);
    STATE.with(|s| *s.borrow_mut() = Some(state.clone()));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let rename_trigger = element_ref();
    let delete_trigger = element_ref();
    let rename_state = state.clone();
    let delete_state = state.clone();
    let drive = state.clone();
    provide_context(state.files_mutate_callbacks());
    provide_context(state.files_window().inline_create(&state, copy.read_only()));
    provide_context(state.files_window().inline_rename(&state, copy.read_only()));
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .accessibility_label("Drive naming")
                .on_press(move || ACTION.with(|s| s.borrow_mut().take().unwrap())(drive.clone())),
        )
        .child(
            nsh_base::button()
                .element_ref(&rename_trigger)
                .accessibility_label("Begin file rename")
                .on_press(move || {
                    let target = file_target(&rename_state);
                    (rename_state.files_mutate_callbacks().rename)(target, rename_trigger).unwrap();
                }),
        )
        .child(
            nsh_base::button()
                .element_ref(&delete_trigger)
                .accessibility_label("Begin file delete")
                .on_press(move || {
                    let target = file_target(&delete_state);
                    (delete_state.files_mutate_callbacks().delete)(target, delete_trigger).unwrap();
                }),
        )
        .child(octarium_ui_files::view::files::files_panel(
            state.model,
            Rc::new(|_| Ok(())),
            Rc::new(|_, _| Ok(())),
            state.files_create_callback(),
            computed(|| true),
            copy.read_only(),
        ))
        .child(
            state
                .files_window()
                .mutation_dialogs(&state, copy.read_only()),
        )
}

fn mutate_ui(mut h: FilesHarness) -> (MenuHarness, MountedHarness) {
    let mut model: crate::nsh::window::model::Model = h.model().into();
    let child_path = FilesTreePath::entry("notes.txt").unwrap();
    let child = TreeProjectionItem {
        key: TreeProjectionKey::Node(child_path.clone()),
        path: child_path,
        name: "notes.txt".into(),
        kind: TreeProjectionKind::File,
        is_symlink: false,
        expanded: false,
        children: vec![],
    };
    let tree = TreeProjectionItem {
        key: root_key(),
        path: FilesTreePath::Root,
        name: "captured root".into(),
        kind: TreeProjectionKind::Directory,
        is_symlink: false,
        expanded: true,
        children: vec![child],
    };
    model.files.scope = Some(crate::runtime::tests::files_create::capture().scope);
    model.files.tree = Some(tree.clone());
    h.seed_tree(tree);
    let (connection, h) = h.detach();
    let _ = connection
        .feature::<crate::nsh::window::FilesHandle>()
        .unwrap()
        .try_take();
    CONFIG.with(|s| *s.borrow_mut() = Some((connection, model)));
    let mut ui = MenuHarness::new(&Root::new::<MutateFixture>(|| ()), 420.0, 700.0);
    ui.core
        .set_task_runtime(crate::async_runtime::runtime().clone());
    ui.settle();
    (ui, h)
}

fn pump_until(
    ui: &mut MenuHarness,
    h: &mut MountedHarness,
    predicate: impl Fn(&MenuHarness) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.pump();
        ui.core.run_component_tasks();
        ui.settle();
        run(ui, |state| state.poll_connection());
        if predicate(ui) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "mutation dialog did not settle: {:?}",
            ui.texts.values().collect::<Vec<_>>()
        );
        thread::yield_now();
    }
}

fn file_target(state: &ViewState) -> ResourceTarget {
    state.model.with_untracked(|m| {
        let scope = m.files.scope.clone().unwrap();
        let child = m.files.tree.as_ref().unwrap().children[0].clone();
        ResourceTarget {
            scope,
            key: child.key,
            path: child.path,
            kind: child.kind,
            is_symlink: child.is_symlink,
        }
    })
}

#[test]
fn file_rename_and_delete_dialogs_execute_wire_operations_and_surface_errors() {
    let renames = Arc::new(AtomicUsize::new(0));
    let deletes = Arc::new(AtomicUsize::new(0));
    let rename_count = renames.clone();
    let delete_count = deletes.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_ACCESS {
            return None;
        }
        let access: WireFileAccess = serde_json::from_value(request.arguments.clone()).unwrap();
        let outcome = match access.operation {
            WireFileOperation::Rename { path, new_name } => {
                assert_eq!(path.to_path_buf(), Path::new("notes.txt"));
                assert_eq!(new_name, "renamed.txt");
                rename_count.fetch_add(1, Ordering::SeqCst);
                Ok(WireFileValue::Renamed {
                    path: WirePath::new("renamed.txt").unwrap(),
                })
            }
            WireFileOperation::Delete { path } => {
                assert_eq!(path.to_path_buf(), Path::new("notes.txt"));
                let attempt = delete_count.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    Err(WireFileFailure::WriteFailed {
                        detail: "permission denied fixture".into(),
                    })
                } else {
                    Ok(WireFileValue::Deleted)
                }
            }
            _ => return None,
        };
        Some(Outcome::Completed {
            body: serde_json::to_value(WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: access.workspace,
                outcome,
            })
            .unwrap(),
        })
    });

    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = mutate_ui(h);

    // 1. Open inline rename on the `notes.txt` row: no modal opens, stem is pre-selected,
    // typing `renamed.txt` and confirming executes `WireFileOperation::Rename` and closes inline input.
    ui.press("Begin file rename");
    assert!(
        ui.modals.is_empty(),
        "file rename must render inline on row, not as a modal"
    );
    let input = *ui.inputs.keys().next().unwrap();
    assert!(
        ui.selections.contains(&(input, 0, 5)),
        "expected stem selection (0, 5) on notes.txt, got: {:?}",
        ui.selections
    );
    assert!(ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "renamed.txt".into(),
            count: 0,
        },
    ));
    ui.settle();
    ui.press("Save");
    pump_until(&mut ui, &mut h, |ui| ui.inputs.is_empty());
    assert_eq!(renames.load(Ordering::SeqCst), 1);

    // 2. Open delete dialog: first failure stays open showing error, second succeeds.
    ui.press("Begin file delete");
    assert!(ui.texts.values().any(|t| t.contains("notes.txt")));
    let press_delete = |ui: &mut MenuHarness| {
        let button = ui.test_ids["file-delete-confirm"];
        ui.focus(button);
        assert!(
            ui.core
                .component_event(button, EventKind::Press, &EventPayload::None)
        );
        ui.settle();
    };
    press_delete(&mut ui);
    pump_until(&mut ui, &mut h, |ui| {
        ui.texts.values().any(|t| t.contains("Delete failed:"))
    });
    press_delete(&mut ui);
    pump_until(&mut ui, &mut h, |ui| !ui.has_test_id("file-delete-dialog"));
    assert_eq!(deletes.load(Ordering::SeqCst), 2);
}

#[test]
fn tree_mutation_confirmation_refuses_a_replaced_files_scope() {
    use octarium_ui_files::view::files::form::FileMutation;

    let peer = files_peer(Arc::default(), |_| None);
    let mut harness = FilesHarness::new();
    harness.install(&peer);
    let (mut ui, _harness) = mutate_ui(harness);

    run(&mut ui, |state| {
        for rename in [true, false] {
            let target = file_target(&state);
            let scope = target.scope.clone();
            if rename {
                (state.files_mutate_callbacks().rename)(target, element_ref()).unwrap();
                let FileMutation::Rename { value, .. } =
                    state.files_window().mutation.get_untracked().unwrap()
                else {
                    panic!("expected rename form");
                };
                value.set("renamed.txt".into());
            } else {
                (state.files_mutate_callbacks().delete)(target, element_ref()).unwrap();
            }
            let token = state
                .files_window()
                .mutation
                .get_untracked()
                .unwrap()
                .token()
                .clone();
            state
                .model
                .update(|model| model.files.scope.as_mut().unwrap().incarnation += 1);
            if rename {
                state.files_window().confirm_rename(&state, &token);
            } else {
                state.files_window().confirm_delete(&state, &token);
            }
            let (pending, error) = match state.files_window().mutation.get_untracked().unwrap() {
                FileMutation::Rename { pending, error, .. }
                | FileMutation::Delete { pending, error, .. } => (pending, error),
            };
            assert!(!pending.get_untracked(), "stale form started a mutation");
            assert!(error.get_untracked().is_some());
            state.files_window().dismiss_mutation();
            state.model.update(|model| model.files.scope = Some(scope));
        }
    });
}

#[test]
fn tab_rename_dialog_rejects_stale_callbacks_and_submits_once() {
    let renames = Arc::new(AtomicUsize::new(0));
    let rename_count = renames.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_ACCESS {
            return None;
        }
        let access: WireFileAccess = serde_json::from_value(request.arguments.clone()).unwrap();
        let WireFileOperation::Rename { path, new_name } = access.operation else {
            return None;
        };
        assert_eq!(path.to_path_buf(), Path::new("notes.txt"));
        assert_eq!(new_name, "renamed.txt");
        rename_count.fetch_add(1, Ordering::SeqCst);
        Some(Outcome::Completed {
            body: serde_json::to_value(WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: access.workspace,
                outcome: Ok(WireFileValue::Renamed {
                    path: WirePath::new("renamed.txt").unwrap(),
                }),
            })
            .unwrap(),
        })
    });
    let mut harness = FilesHarness::new();
    harness.install(&peer);
    let (mut ui, mut harness) = mutate_ui(harness);

    let open = |ui: &mut MenuHarness, current: Rc<Cell<bool>>| {
        run(ui, move |state| {
            let target = file_target(&state);
            let FilesTreePath::Entry(file) = target.path else {
                panic!("file fixture");
            };
            state
                .begin_tab_file_rename(
                    target.scope,
                    file,
                    element_ref(),
                    Rc::new(move || current.get()),
                )
                .unwrap();
        });
        assert!(ui.has_test_id("shared-naming-dialog"));
        change(ui, "renamed.txt");
    };
    let current = Rc::new(Cell::new(true));
    open(&mut ui, current.clone());
    current.set(false);
    ui.press("Save");
    assert!(ui.has_test_id("shared-naming-dialog"));
    assert!(
        ui.texts
            .values()
            .any(|text| text.contains("no longer current"))
    );
    assert_eq!(renames.load(Ordering::SeqCst), 0);

    let prior = Rc::new(RefCell::new(None));
    let captured = prior.clone();
    run(&mut ui, move |state| {
        *captured.borrow_mut() = state
            .files_window()
            .mutation
            .with_untracked(|form| form.as_ref().map(|form| form.token().clone()));
        state.files_window().dismiss_mutation();
    });
    open(&mut ui, Rc::new(Cell::new(true)));
    let token = prior.borrow_mut().take().unwrap();
    run(&mut ui, move |state| {
        state.files_window().confirm_rename(&state, &token)
    });
    assert!(ui.has_test_id("shared-naming-dialog"));
    assert_eq!(renames.load(Ordering::SeqCst), 0);
    run(&mut ui, |state| {
        let token = state
            .files_window()
            .mutation
            .get_untracked()
            .unwrap()
            .token()
            .clone();
        let (listener, ()) = nsh_core::element::reactive::create_root(|| {
            state.files_window().confirm_rename(&state, &token);
        });
        // Drop the origin before the window pumps the asynchronous RPC.
        listener.dispose();
        assert!(!listener.is_live());
    });
    pump_until(&mut ui, &mut harness, |ui| {
        !ui.has_test_id("shared-naming-dialog")
    });
    assert_eq!(renames.load(Ordering::SeqCst), 1);
}

#[test]
fn context_menu_rename_and_delete_survive_popup_owner_disposal() {
    use std::time::SystemTime;

    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let renames = Arc::new(AtomicUsize::new(0));
    let deletes = Arc::new(AtomicUsize::new(0));
    let rename_count = renames.clone();
    let delete_count = deletes.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_ACCESS {
            return None;
        }
        let access: WireFileAccess = serde_json::from_value(request.arguments.clone()).unwrap();
        let outcome = match access.operation {
            WireFileOperation::Rename { path, new_name } => {
                assert_eq!(path.to_path_buf(), Path::new("notes.txt"));
                assert_eq!(new_name, "renamed.txt");
                rename_count.fetch_add(1, Ordering::SeqCst);
                Ok(WireFileValue::Renamed {
                    path: WirePath::new("renamed.txt").unwrap(),
                })
            }
            WireFileOperation::Delete { path } => {
                assert_eq!(path.to_path_buf(), Path::new("notes.txt"));
                delete_count.fetch_add(1, Ordering::SeqCst);
                Ok(WireFileValue::Deleted)
            }
            _ => return None,
        };
        Some(Outcome::Completed {
            body: serde_json::to_value(WireFileReply {
                schema: WIRE_SCHEMA_VERSION,
                workspace: access.workspace,
                outcome,
            })
            .unwrap(),
        })
    });

    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = mutate_ui(h);

    let open_row_context = |ui: &mut MenuHarness| {
        let row = *ui
            .labels
            .iter()
            .find(|(label, _)| label.contains("notes.txt"))
            .expect("notes.txt row label")
            .1;
        let mut host = row;
        while !ui.context_hosts.contains(&host) {
            host = ui.parents[&host];
        }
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
    };
    let finish_popup_exit = |ui: &mut MenuHarness| {
        clock.advance_to(clock.now() + Duration::from_millis(250));
        ui.settle();
    };

    // 1. Open rename from context menu, let popup exit and dispose its menu owner,
    // type a new name, confirm Save becomes enabled, then dismiss with X.
    open_row_context(&mut ui);
    ui.press("Rename");
    finish_popup_exit(&mut ui);
    let input = *ui.inputs.keys().next().expect("inline rename input");
    assert!(ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "renamed.txt".into(),
            count: 0,
        },
    ));
    ui.settle();
    assert!(!ui.accessibility[&ui.labels["Save"]].state.disabled);
    ui.press("Dismiss");
    assert!(ui.inputs.is_empty());
    assert_eq!(renames.load(Ordering::SeqCst), 0);

    // 2. Open rename again, let popup owner dispose, type a new name, and confirm with Save.
    open_row_context(&mut ui);
    ui.press("Rename");
    finish_popup_exit(&mut ui);
    let input = *ui.inputs.keys().next().expect("inline rename input");
    assert!(ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "renamed.txt".into(),
            count: 0,
        },
    ));
    ui.settle();
    assert!(!ui.accessibility[&ui.labels["Save"]].state.disabled);
    ui.press("Save");
    pump_until(&mut ui, &mut h, |ui| ui.inputs.is_empty());
    assert_eq!(renames.load(Ordering::SeqCst), 1);

    // 3. Open delete from context menu, let popup owner dispose, then cancel cleanly.
    open_row_context(&mut ui);
    ui.press("Delete");
    finish_popup_exit(&mut ui);
    assert!(ui.has_test_id("file-delete-dialog"));
    ui.press("Cancel");
    assert!(!ui.has_test_id("file-delete-dialog"));
    assert_eq!(deletes.load(Ordering::SeqCst), 0);

    // 4. Open delete again, let popup owner dispose, then confirm wire deletion.
    open_row_context(&mut ui);
    ui.press("Delete");
    finish_popup_exit(&mut ui);
    assert!(ui.has_test_id("file-delete-dialog"));
    let button = ui.test_ids["file-delete-confirm"];
    ui.focus(button);
    assert!(
        ui.core
            .component_event(button, EventKind::Press, &EventPayload::None)
    );
    ui.settle();
    pump_until(&mut ui, &mut h, |ui| !ui.has_test_id("file-delete-dialog"));
    assert_eq!(deletes.load(Ordering::SeqCst), 1);
}
