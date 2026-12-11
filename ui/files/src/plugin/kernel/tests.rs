use std::{cell::RefCell, path::Path, rc::Rc, sync::Arc};

use nsh_core::element::reactive::{Owner, Runtime};
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::{
    settings::locale::SupportedLocale,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use octarium_i18n::I18n;
use octarium_ui_ipc::request::Requests;
use octarium_ui_plugin_wire::HostFacts;
use octarium_ui_window::{
    dock::tiling::LeafId,
    plugin::{CloseCx, CommandCx, RestoreCx, SaveCx, TabCx, TabItem, WindowCommands},
    window::EventBus,
};

use super::*;
use crate::{create::FileCreateTarget, runtime::FilesWorkspaceOwner, view::files::KIND_ID};

#[derive(Default)]
struct NoCommands;

impl WindowCommands for NoCommands {
    fn select(&self, _: &TabItem) {}
    fn place(&self, _: TabItem, _: Option<LeafId>) {}
    fn toggle_maximized(&self, _: LeafId) {}
    fn request_close(&self, _: &TabItem) {}
    fn restore_host(&self, _: &TabItem) {}
}

struct FakeHost {
    copy: Copy,
    connected: bool,
    blocked: bool,
    confirmed: bool,
    admitted: RefCell<Vec<(u64, WorkspaceKey, WorkspaceFileId)>>,
    calls: RefCell<Vec<String>>,
}

impl FakeHost {
    fn new(copy: Copy) -> Self {
        Self {
            copy,
            connected: false,
            blocked: false,
            confirmed: false,
            admitted: RefCell::default(),
            calls: RefCell::default(),
        }
    }
}

impl FilesHost for FakeHost {
    fn copy(&self) -> Copy {
        self.copy
    }

    fn connected(&self) -> bool {
        self.connected
    }

    fn navigation_blocked(&self) -> bool {
        self.blocked
    }

    fn confirm_close(&self, _: &WorkspaceKey, _: &WorkspaceFileId) -> bool {
        self.confirmed
    }

    fn admit_close(
        &self,
        id: u64,
        workspace: &WorkspaceKey,
        file: &WorkspaceFileId,
    ) -> Result<Option<CloseHandle>, String> {
        self.admitted
            .borrow_mut()
            .push((id, workspace.clone(), file.clone()));
        Ok(None)
    }

    fn select(&self, workspace: &WorkspaceKey, file: &WorkspaceFileId) {
        self.calls
            .borrow_mut()
            .push(format!("select {workspace:?} {file:?}"));
    }

    fn restore_host(&self, _: &WorkspaceKey, _: &WorkspaceFileId) {
        self.calls.borrow_mut().push("restore".to_owned());
    }

    fn after_drop(&self, _: &WorkspaceKey, _: &WorkspaceFileId) {
        self.calls.borrow_mut().push("drop".to_owned());
    }
}

/// A workspace owner only to fix `FilesHandle`'s type parameter; no handle is
/// built in these tests.
struct TestOwner;

impl FilesWorkspaceOwner for TestOwner {
    fn key(&self) -> &WorkspaceKey {
        unimplemented!()
    }
    fn workspace_root(&self) -> &Path {
        unimplemented!()
    }
    fn daemon_service_id(&self) -> Result<ServiceId, String> {
        unimplemented!()
    }
    fn requests(&self) -> &Arc<Requests> {
        unimplemented!()
    }
    fn supports_directory_patches(&self) -> bool {
        false
    }
    fn register_file_creation(&self) -> FileCreateTarget {
        unimplemented!()
    }
    fn cached_session_keys(&self) -> Vec<SessionKey> {
        Vec::new()
    }
}

fn in_owner<T>(run: impl FnOnce(&Owner) -> T) -> T {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    run(&Owner::current())
}

fn copy() -> Copy {
    signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only()
}

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: octarium_api::BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    }
}

fn file() -> WorkspaceFileId {
    WorkspaceFileId::new("src/main.rs").unwrap()
}

fn item() -> TabItem {
    TabItem::new(
        tab_key(&workspace(), &file()),
        FileTabData::new(workspace(), file()),
    )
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

#[test]
fn a_file_tab_presents_its_name_and_close_title() {
    in_owner(|owner| {
        let host = FakeHost::new(copy());
        let state = Rc::new(FilesState::new(owner, Rc::new(host), None));
        let tabs = FilesTabs::new(state);
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = TabCx::new(facts(), &bus, &commands);
        let parts = tabs.presentation(&cx, &item()).expect("file tab");
        assert_eq!(parts.title, "main.rs");
        assert_eq!(parts.close_title, "main.rs");
        assert!(!parts.dirty);
    });
}

#[test]
fn a_file_tab_has_a_native_body() {
    in_owner(|owner| {
        let state = Rc::new(FilesState::new(owner, Rc::new(FakeHost::new(copy())), None));
        let tabs = FilesTabs::new(state);
        assert!(matches!(tabs.body(), Body::Native(_)));
    });
}

#[test]
fn a_file_tab_saves_and_restores_its_editor_payload() {
    in_owner(|owner| {
        let state = Rc::new(FilesState::new(owner, Rc::new(FakeHost::new(copy())), None));
        let tabs = FilesTabs::new(state);
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = TabCx::new(facts(), &bus, &commands);
        let workspace = workspace();
        let saved = tabs.save(&SaveCx { tab: cx }, &item()).expect("saved");
        assert_eq!(saved.kind, KIND_ID);
        assert_eq!(saved.schema, FILE_SCHEMA);

        let restored = tabs
            .restore(
                &RestoreCx {
                    tab: cx,
                    workspace: &workspace,
                },
                saved,
            )
            .expect("restored");
        assert_eq!(restored.key(), item().key());

        let close = CloseCx {
            tab: cx,
            workspace: &workspace,
        };
        assert!(tabs.unopened(&close, &restored));
        tabs.local_close(
            &CommandCx {
                tab: cx,
                leaf: None,
            },
            &restored,
        );
        assert!(!tabs.unopened(&close, &restored));
    });
}

#[test]
fn only_this_kinds_payload_is_restored() {
    in_owner(|owner| {
        let state = Rc::new(FilesState::new(owner, Rc::new(FakeHost::new(copy())), None));
        let tabs = FilesTabs::new(state);
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = TabCx::new(facts(), &bus, &commands);
        let workspace = workspace();
        let foreign = SavedTab::new(
            KindId::from_static("other"),
            FILE_SCHEMA,
            serde_json::json!({}),
        );
        assert!(
            tabs.restore(
                &RestoreCx {
                    tab: cx,
                    workspace: &workspace,
                },
                foreign
            )
            .is_none()
        );
    });
}

#[test]
fn close_identity_is_parsed_from_the_resource_key() {
    in_owner(|owner| {
        let mut host = FakeHost::new(copy());
        host.confirmed = true;
        let state = Rc::new(FilesState::new(owner, Rc::new(host), None));
        let tabs = FilesTabs::new(state);
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = TabCx::new(facts(), &bus, &commands);
        let workspace = workspace();
        let close = CloseCx {
            tab: cx,
            workspace: &workspace,
        };
        let resource = FileResource::new(workspace.clone(), file(), 0).id();
        assert!(tabs.confirms(&close, &resource));
        assert!(
            tabs.admit(&close, 7, &workspace, &resource)
                .unwrap()
                .is_none()
        );
    });
}

#[test]
fn selecting_a_tab_reaches_the_host_and_opens_it() {
    in_owner(|owner| {
        let state = Rc::new(FilesState::new(owner, Rc::new(FakeHost::new(copy())), None));
        state.mark_unopened(workspace(), file());
        let tabs = FilesTabs::new(state.clone());
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = CommandCx {
            tab: TabCx::new(facts(), &bus, &commands),
            leaf: Some(LeafId(1)),
        };
        assert!(tabs.select(&cx, &item()));
        assert!(!state.is_unopened(&workspace(), &file()));
    });
}

#[test]
fn the_plugin_declares_its_kind_and_mounts_one_tab() {
    in_owner(|owner| {
        let built = plugin::<TestOwner>(Rc::new(FakeHost::new(copy())), None);
        assert!(built.manifest.kinds.contains(&KIND_ID));
        let factory = built.window.as_ref().expect("window half");
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let window = factory(&WindowInstall {
            owner,
            bus: &bus,
            commands: &commands,
        })
        .expect("mounts");
        assert_eq!(window.tabs.len(), 1);
    });
}
