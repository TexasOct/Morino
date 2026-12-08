//! The actual sidebar's secondary/keyboard menu must not navigate.
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use nsh_core::{EventKind, EventPayload, element::Root, prelude::*};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;

use octarium_ui_window::menu::tests::MenuHarness;

use super::super::*;
use crate::{
    nsh::{
        ui::shell::naming::naming,
        window::{model::ProjectRow, pane::projection::Pane},
    },
    runtime::{
        Connection,
        tests::rename::{Harness, model, peer},
    },
};

type Action = Box<dyn FnOnce(ViewState)>;
thread_local! {
    static CONNECTION: RefCell<Option<Connection>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}
#[component]
fn Fixture() -> impl IntoElement {
    let state = ViewState::fixture(CONNECTION.with(|s| s.borrow_mut().take().unwrap()));
    let (mut model, _) = model();
    model.projects.push(ProjectRow {
        archived: false,
        version: Some(octarium_api::snapshots::RegistryVersion {
            generation: "project-test".into(),
            revision: 8,
        }),
        id: model.workspaces[0].project_id.clone(),
        title: "Project".into(),
    });
    let mut selected = model.workspaces[0].clone();
    selected.key.workspace =
        octarium_domain::workspace::WorkspaceId::parse("selected-other").unwrap();
    selected.title = "Selected".into();
    model.selected = Some(selected.key.clone());
    model.workspaces.push(selected);
    state.model.set(model.into());
    let pane = Pane::new(&state.for_leaf(0));
    let layout = Layout::new(&state, &pane);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let drive = state.clone();
    let removal = project_actions::Removal(signal(None));
    provide_context(removal);
    view()
        .flex_row()
        .w_full()
        .h_full()
        .child(navigation(
            state.clone(),
            layout,
            signal(false),
            copy.read_only(),
        ))
        .child(
            nsh_base::button()
                .accessibility_label("Drive sidebar")
                .on_press(move || ACTION.with(|s| s.borrow_mut().take().unwrap())(drive.clone())),
        )
        .child(project_actions::modal(
            state.clone(),
            removal,
            copy.read_only(),
        ))
        .child(naming(state, copy.read_only()))
}
fn ui(h: &mut Harness) -> MenuHarness {
    CONNECTION.with(|s| *s.borrow_mut() = Some(h.detach()));
    MenuHarness::new(&Root::new::<Fixture>(|| ()), 1600.0, 900.0)
}
fn run(ui: &mut MenuHarness, action: impl FnOnce(ViewState) + 'static) {
    ACTION.with(|s| *s.borrow_mut() = Some(Box::new(action)));
    ui.press("Drive sidebar");
}
fn open(ui: &mut MenuHarness, keyboard: bool) {
    open_row(ui, "Select workspace Old name", keyboard);
}
fn open_row(ui: &mut MenuHarness, label: &str, keyboard: bool) {
    let row = ui.labels[label];
    let mut host = row;
    while !ui.context_hosts.contains(&host) {
        host = ui.parents[&host];
    }
    ui.focus(row);
    let event = nsh_core::ContextMenuEvent::new(
        nsh_core::Point::new(px(4.0), px(5.0)),
        nsh_core::Point::new(px(44.0), px(85.0)),
        Default::default(),
        if keyboard {
            None
        } else {
            Some(nsh_core::PointerType::Mouse)
        },
    );
    // NSH dispatches adopted trigger-slot handlers but returns the button's
    // own handled flag; prove the actual menu, not that unrelated flag.
    ui.core.component_event(
        host,
        EventKind::ContextMenu,
        &EventPayload::ContextMenu(event),
    );
    ui.settle();
    assert!(ui.menu_items().contains("Rename…"));
}

#[test]
fn project_options_and_right_click_share_the_delete_confirmation() {
    for ellipsis in [false, true] {
        let peer = peer(|_| None);
        let mut h = Harness::new(peer.control.clone());
        let mut ui = ui(&mut h);
        if ellipsis {
            ui.press("Project options");
        } else {
            open_row(&mut ui, "Collapse project Project", false);
        }
        assert!(ui.menu_items().contains("Rename…"));
        assert!(ui.menu_items().contains("Delete project"));
        assert!(!ui.menu_items().contains("Open in Finder"));
        ui.press("Delete project");
        assert!(
            ui.texts
                .values()
                .any(|text| text.contains("Adding the folder again will not restore them"))
        );
        ui.press("Cancel");
        run(&mut ui, |state| {
            assert_eq!(state.model.get_untracked().projects.len(), 1)
        });
    }
}

#[test]
fn project_menu_freezes_authority_at_dialog_open_and_refuses_a_newer_revision() {
    let calls = Arc::new(Mutex::new(0));
    let counter = calls.clone();
    let peer = peer(move |_| {
        *counter.lock().unwrap() += 1;
        None
    });
    let mut h = Harness::new(peer.control.clone());
    let before = *calls.lock().unwrap();
    let mut ui = ui(&mut h);
    run(&mut ui, |state| {
        state
            .model
            .update(|m| m.projects[0].title = "Current project".into());
    });
    open_row(&mut ui, "Collapse project Current project", true);
    ui.press("Rename…");
    assert_eq!(ui.input_values.values().next().unwrap(), "Current project");
    run(&mut ui, |state| {
        let selected = state.model.with_untracked(|m| m.selected.clone());
        assert_eq!(
            selected.as_ref().unwrap().workspace.as_str(),
            "selected-other"
        );
        let naming = state.naming.get_untracked().unwrap();
        let crate::nsh::window::rename::Target::Project(capture) = naming.capture else {
            panic!("expected the original project capture");
        };
        assert_eq!(capture.version.revision, 8);
        naming.value.set("Candidate".into());
        state
            .model
            .update(|m| m.projects[0].version.as_mut().unwrap().revision += 1);
        state.confirm_name();
        assert!(matches!(
            naming.phase.get_untracked(),
            Some(octarium_ui_window::window::rename::RenamePhase::Failed(_))
        ));
        assert_eq!(state.model.with_untracked(|m| m.selected.clone()), selected);
    });
    h.pump();
    assert_eq!(*calls.lock().unwrap(), before);
}
#[test]
fn pressing_the_selected_workspace_preserves_the_window_selection() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h);
    let original = Rc::new(std::cell::Cell::new(0));
    let observed = original.clone();
    run(&mut ui, move |state| {
        observed.set(state.model.get_untracked().request)
    });
    ui.press("Select workspace Selected");
    run(&mut ui, move |state| {
        assert_eq!(state.model.get_untracked().request, original.get());
        assert_eq!(
            state
                .model
                .get_untracked()
                .selected
                .unwrap()
                .workspace
                .as_str(),
            "selected-other"
        );
    });
}

#[test]
fn clicking_a_retained_workspace_from_the_draft_still_navigates() {
    use crate::nsh::window::Page;
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h);
    run(&mut ui, |state| state.page.set(Page::LocalDraft));
    ui.press("Select workspace Selected");
    run(&mut ui, |state| {
        assert_eq!(state.page.get_untracked(), Page::Workspace)
    });
}

#[test]
fn inactive_workspace_context_captures_exact_target_without_navigation_or_any_rpc() {
    for keyboard in [false, true] {
        let calls = Arc::new(Mutex::new(0));
        let counter = calls.clone();
        let peer = peer(move |_| {
            *counter.lock().unwrap() += 1;
            None
        });
        let mut h = Harness::new(peer.control.clone());
        let bootstrap_calls = *calls.lock().unwrap();
        let mut ui = ui(&mut h);
        open(&mut ui, keyboard);
        assert!(ui.menu_items().contains("Rename…"));
        ui.press("Rename…");
        assert_eq!(ui.inputs.len(), 1);
        assert_eq!(ui.input_values.values().next().unwrap(), "Old name");
        run(&mut ui, |state| {
            assert_eq!(
                state
                    .model
                    .get_untracked()
                    .selected
                    .unwrap()
                    .workspace
                    .as_str(),
                "selected-other"
            );
            let target = state.naming.get_untracked().unwrap().capture.clone();
            let crate::nsh::window::rename::Target::Workspace(capture) = target else {
                panic!("workspace naming must retain its capture");
            };
            assert_eq!(capture.workspace.workspace.as_str(), "captured");
            state.cancel_name();
        });
        assert_eq!(ui.focused, Some(ui.labels["Select workspace Old name"]));
        h.pump();
        assert_eq!(
            *calls.lock().unwrap(),
            bootstrap_calls,
            "opening/closing the captured menu/dialog is not workspace acquisition or rename"
        );
    }
}
#[test]
fn an_open_menu_cannot_rename_a_row_reparented_after_opening() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h);
    open(&mut ui, false);
    let item = ui.labels["Rename…"];
    run(&mut ui, |state| {
        state.model.update(|m| {
            m.workspaces[0].project_id =
                octarium_domain::workspace::ProjectId::from_persisted_path(std::path::Path::new(
                    "/other-parent",
                ))
                .unwrap();
        })
    });
    // Reproduce a queued callback using the OLD node, not the new selection.
    ui.core
        .component_event(item, EventKind::Press, &EventPayload::None);
    ui.settle();
    assert!(ui.inputs.is_empty());
    run(&mut ui, |state| {
        assert!(state.naming.get_untracked().is_none());
        assert_eq!(
            state
                .model
                .get_untracked()
                .selected
                .unwrap()
                .workspace
                .as_str(),
            "selected-other"
        );
    });
}
