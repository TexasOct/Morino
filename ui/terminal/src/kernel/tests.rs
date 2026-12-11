use std::{cell::RefCell, rc::Rc};

use nsh_core::element::reactive::{Owner, Runtime};
use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_ui_plugin::compose::WindowInstall;
use octarium_ui_plugin_wire::HostFacts;
use octarium_ui_window::{
    plugin::{Body, CloseCx, CommandCx, MenuCx, RestoreCx, SaveCx, TabCx, TabItem, WindowCommands},
    window::EventBus,
};

use super::*;
use crate::view::{TerminalDockActions, TerminalFocus};

#[derive(Default)]
struct FakeCommands {
    restored: RefCell<Vec<String>>,
}

impl WindowCommands for FakeCommands {
    fn select(&self, _: &TabItem) {}
    fn place(&self, _: TabItem, _: Option<LeafId>) {}
    fn toggle_maximized(&self, _: LeafId) {}
    fn request_close(&self, _: &TabItem) {}
    fn restore_host(&self, item: &TabItem) {
        self.restored.borrow_mut().push(item.key.key.clone());
    }
}

struct FakeHost {
    saved: Rc<RefCell<Option<SavedTerminal>>>,
    restored: Rc<RefCell<Vec<(u64, WorkspaceKey)>>>,
    admitted: Rc<RefCell<Vec<(u64, ResourceId)>>>,

    opened: Rc<RefCell<Vec<Option<TerminalAgentKind>>>>,
    selected: Rc<RefCell<Vec<u64>>>,
    close_kind: CloseKind,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            saved: Rc::new(RefCell::new(None)),
            restored: Rc::new(RefCell::new(Vec::new())),
            admitted: Rc::new(RefCell::new(Vec::new())),
            opened: Rc::new(RefCell::new(Vec::new())),
            selected: Rc::new(RefCell::new(Vec::new())),
            close_kind: CloseKind::Direct,
        }
    }
}

impl FakeHost {
    fn services(&self) -> TerminalServices {
        let admitted = self.admitted.clone();
        let opened = self.opened.clone();
        let selected = self.selected.clone();
        let saved = self.saved.clone();
        let restored = self.restored.clone();
        let close_kind = self.close_kind.clone();
        TerminalServices {
            copy: None,
            close_requirement: Rc::new(move |_, _| close_kind.clone()),
            close_summary: Rc::new(|_, _| None),
            confirms_close: Rc::new(|_, _| true),
            unopened: Rc::new(|_| false),
            admit_close: Rc::new(move |id, _, resource| {
                admitted.borrow_mut().push((id, resource.clone()));
                Ok(None)
            }),
            settle_close: Rc::new(|_, _| {}),
            focus: Rc::new(|_| {}),
            open_terminal: Rc::new(move |_, agent| opened.borrow_mut().push(agent)),
            select_terminal: Rc::new(move |request, _| selected.borrow_mut().push(request)),
            after_drop: Rc::new(|_, _| {}),
            saved: Rc::new(move |_| saved.borrow().clone()),
            restore: Rc::new(move |request, workspace, _, _| {
                restored.borrow_mut().push((request, workspace.clone()));
                Ok(Some(request))
            }),
            bindings: Rc::new(|| None),
            font: computed(|| TerminalFont {
                family: None,
                size: None,
                line_height_scale: Default::default(),
            }),
            has_leaf: Rc::new(|_| true),
            clip_guard: Rc::new(|| Box::new(())),
            actions: Rc::new(|_, _| TerminalDockActions {
                focus: TerminalFocus {
                    register: Rc::new(|_| {}),
                    focused: Rc::new(|| {}),
                    is_focused: Rc::new(|| false),
                    content_focused: Rc::new(|| false),
                },
                try_focus: Box::new(|_| {}),
                open_file: Box::new(|_, _| false),
                recover_input: Box::new(|_| {}),
                close_settled: Box::new(|_| {}),
            }),
        }
    }
}

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: octarium_api::BackendId::parse("b").unwrap(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("w").unwrap(),
    }
}

fn with_owner(run: impl FnOnce(&Owner)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    run(&Owner::current());
}

fn install(
    host: Rc<FakeHost>,
    owner: &Owner,
) -> (WindowPlugin, Rc<EventBus>, Rc<dyn WindowCommands>) {
    let plugin = plugin(host.services(), Rc::new(|| Some(workspace())));
    let window = plugin.window.expect("the plugin has a window half");
    let bus = Rc::new(EventBus::default());
    let commands: Rc<dyn WindowCommands> = Rc::new(FakeCommands::default());
    let installed = window(&WindowInstall {
        owner,
        bus: &bus,
        commands: &commands,
    })
    .expect("the window half mounts");
    (installed, bus, commands)
}

fn facts() -> HostFacts<'static> {
    HostFacts {
        request: 1,
        service: None,
        selected: None,
        connected: true,
        observing: true,
        accepted_snapshot: false,
    }
}

fn tab_cx<'a>(bus: &'a Rc<EventBus>, commands: &'a Rc<dyn WindowCommands>) -> TabCx<'a> {
    TabCx::new(facts(), bus, commands)
}

// fn body_cx<'a>(
//     bus: &'a Rc<EventBus>,
//     commands: &'a Rc<dyn WindowCommands>,
//     item: &'a TabItem,
//     copy: DockCopy,
// ) -> BodyCx<'a> {
//     BodyCx {
//         tab: tab_cx(bus, commands),
//         item,
//         leaf: Some(LeafId(3)),
//         copy,
//         interactive: true,
//         facts: FrameFacts {
//             host: facts(),
//             phase: FramePhase::Frame,
//         },
//         projection: None,
//         placements: None,
//         workspace_visible: None,
//         header_visible: None,
//         family: None,
//         primary_surface: false,
//         compact: false,
//     }
// }

#[test]
fn the_plugin_mounts_one_terminal_tab() {
    with_owner(|owner| {
        let host = Rc::new(FakeHost::default());
        let (installed, _, _) = install(host, owner);
        assert_eq!(installed.tabs.len(), 1);
        assert_eq!(installed.tabs[0].id(), KIND_ID);
    });
}

#[test]
fn a_terminal_tab_is_its_binding_resource() {
    with_owner(|owner| {
        let fake = Rc::new(FakeHost::default());
        let host = fake.clone();
        let (installed, bus, commands) = install(host, owner);
        let tabs = &installed.tabs[0];
        let item = TerminalTabs::item(7, None);
        let cx = CommandCx {
            tab: tab_cx(&bus, &commands),
            leaf: Some(LeafId(2)),
        };
        let resource = ResourceId::new(KIND_ID, "7");
        assert_eq!(tabs.resource(&cx, &item), Some(resource.clone()));
        assert!(tabs.owns_resource(&item, &resource));
        assert!(!tabs.owns_resource(&item, &ResourceId::new(KIND_ID, "8")));
        assert!(tabs.select(&cx, &item));
        assert_eq!(*fake.selected.borrow(), [7]);
    });
}

#[test]
fn the_menu_opens_a_terminal_through_the_host() {
    with_owner(|owner| {
        let fake = Rc::new(FakeHost::default());
        let host = fake.clone();
        let (installed, bus, commands) = install(host, owner);
        let tabs = &installed.tabs[0];
        let menu_cx = MenuCx {
            tab: tab_cx(&bus, &commands),
            leaf: None,
            copy: None,
        };
        assert!(
            tabs.menu(&menu_cx)
                .iter()
                .any(|entry| entry.id == "open-terminal")
        );
        let cx = CommandCx {
            tab: tab_cx(&bus, &commands),
            leaf: None,
        };
        tabs.menu_action(&cx, "open-terminal");
        assert_eq!(*fake.opened.borrow(), [None]);
    });
}

#[test]
fn close_admission_goes_through_the_host() {
    with_owner(|owner| {
        let fake = Rc::new(FakeHost::default());
        let host = fake.clone();
        let (installed, bus, commands) = install(host, owner);
        let tabs = &installed.tabs[0];
        let item = TerminalTabs::item(7, None);
        let workspace = workspace();
        let cx = CloseCx {
            tab: tab_cx(&bus, &commands),
            workspace: &workspace,
        };
        let resource = TerminalTabs::resource(7);
        assert_eq!(tabs.requirement(&cx, &item), CloseKind::Direct);
        assert!(
            tabs.admit(&cx, 11, &workspace, &resource)
                .unwrap()
                .is_none()
        );
        assert_eq!(*fake.admitted.borrow(), [(11, resource)]);
        assert!(tabs.confirms(&cx, &TerminalTabs::resource(7)));
    });
}

#[test]
fn remembered_closed_tabs_are_unopened() {
    with_owner(|owner| {
        let state = Rc::new(TerminalState::new(owner, Rc::new(|| Some(workspace()))));
        let tabs = TerminalTabs::new(FakeHost::default().services(), state);
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(FakeCommands::default());
        let item = TerminalTabs::item(7, None);
        let workspace = workspace();
        let cx = CloseCx {
            tab: tab_cx(&bus, &commands),
            workspace: &workspace,
        };
        assert!(!tabs.unopened(&cx, &item));
        tabs.state.remember_closed(7);
        assert!(tabs.unopened(&cx, &item));
    });
}

#[test]
fn saving_and_restoring_round_trips_the_terminal_binding() {
    with_owner(|owner| {
        let id = WorkspaceTerminalId::parse("term-one").unwrap();
        let fake = Rc::new(FakeHost {
            saved: Rc::new(RefCell::new(Some(SavedTerminal::from_parts(id, None)))),
            ..FakeHost::default()
        });
        let host = fake.clone();
        let (installed, bus, commands) = install(host, owner);
        let tabs = &installed.tabs[0];
        let item = TerminalTabs::item(7, None);
        let saved = tabs
            .save(
                &SaveCx {
                    tab: tab_cx(&bus, &commands),
                },
                &item,
            )
            .expect("a retained binding saves");
        assert_eq!(saved.kind, KIND_ID);
        assert_eq!(saved.schema, SAVED_SCHEMA);
        assert_eq!(saved.payload["request"].as_u64(), Some(7));

        let workspace = workspace();
        let restored = tabs
            .restore(
                &RestoreCx {
                    tab: tab_cx(&bus, &commands),
                    workspace: &workspace,
                },
                saved,
            )
            .expect("the saved binding restores");
        assert_eq!(TerminalTabs::request(&restored), Some(7));
        assert_eq!(*fake.restored.borrow(), [(7, workspace)]);
    });
}

#[test]
fn the_native_body_is_plugin_owned() {
    with_owner(|owner| {
        let fake = Rc::new(FakeHost::default());
        let (installed, _, _) = install(fake, owner);
        // The plugin assembles the retained Dock itself; the body is native.
        assert!(matches!(installed.tabs[0].body(), Body::Native(_)));
    });
}
