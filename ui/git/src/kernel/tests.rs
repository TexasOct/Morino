use std::{cell::RefCell, collections::HashMap, rc::Rc};

use nsh_core::{element::reactive::Runtime, prelude::*};
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::{settings::locale::SupportedLocale, workspace::WorkspaceId};
use octarium_i18n::I18n;
use octarium_ui_plugin::compose::WindowInstall;
use octarium_ui_plugin_wire::HostFacts;
use octarium_ui_window::{
    Surface,
    dock::tiling::LeafId,
    plugin::{
        Body, FrameCx, FrameObserver, FrameOutcome, FramePhase, RestoreCx, SaveCx, TabCx, TabKind,
        TabPersistence, WindowCommands, WindowHost,
    },
    window::EventBus,
};

use super::*;
use crate::{
    plugin::GitPublication,
    reader::{GitIntent, GitScope, GitView},
    view::git::{GIT_DOCK, tab::GitTab},
};

fn workspace_key() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::new(),
    }
}

fn in_owner<T>(run: impl FnOnce(&Owner) -> T) -> T {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    run(&Owner::current())
}

fn host_facts() -> HostFacts<'static> {
    HostFacts {
        request: 5,
        service: None,
        selected: None,
        connected: true,
        observing: true,
        accepted_snapshot: false,
    }
}

#[derive(Default)]
struct NoCommands;

impl WindowCommands for NoCommands {
    fn select(&self, _: &octarium_ui_window::plugin::TabItem) {}
    fn place(&self, _: octarium_ui_window::plugin::TabItem, _: Option<LeafId>) {}
    fn toggle_maximized(&self, _: LeafId) {}
    fn request_close(&self, _: &octarium_ui_window::plugin::TabItem) {}
    fn restore_host(&self, _: &octarium_ui_window::plugin::TabItem) {}
}

fn services() -> GitServices {
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only();
    GitServices {
        connected: Rc::new(|| true),
        copy,
        active: Rc::new(|| computed(|| true)),
        maximized: Rc::new(|| computed(|| false)),
        composing: Rc::new(|| computed(|| false)),
        submit: Rc::new(|_: GitIntent| Ok(())),
        open_tab: Rc::new(|_| {}),
        open_worktree: Rc::new(|_| {}),
        toggle_maximized: Rc::new(|| {}),
    }
}

fn tab_cx<'a>(bus: &'a Rc<EventBus>, commands: &'a Rc<dyn WindowCommands>) -> TabCx<'a> {
    TabCx::new(host_facts(), bus, commands)
}

fn publication(scope: GitScope) -> GitPublication {
    GitPublication {
        view: GitView {
            scope: Some(scope),
            generation: 1,
            ..GitView::default()
        },
        summaries: HashMap::new(),
    }
}

#[test]
fn plugin_contributes_one_tab_page_and_frame() {
    in_owner(|owner| {
        let services = services();
        let plugin = plugin(services, None);
        assert_eq!(plugin.manifest.plugin, "octarium.git");
        assert_eq!(plugin.manifest.kinds, [KIND]);

        let factory = plugin
            .window
            .as_ref()
            .expect("the plugin has a window half");
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let contribution = factory(&WindowInstall {
            owner,
            bus: &bus,
            commands: &commands,
        })
        .expect("the window half builds");
        assert_eq!(contribution.tabs.len(), 1);
        assert_eq!(contribution.tabs[0].id(), KIND);
        assert_eq!(contribution.pages.len(), 1);
        assert_eq!(contribution.pages[0].surface, Surface::Dock);
        assert_eq!(contribution.pages[0].descriptor.id, GIT_DOCK.id);
        assert!(contribution.frame.is_some());

        let mut window = WindowHost::new();
        window
            .install(plugin.manifest.clone(), contribution)
            .expect("the plugin installs");
        assert!(window.tab(&KIND).is_some());
        assert!(window.page(GIT_DOCK.id).is_some());
    });
}

#[test]
fn a_git_tab_presents_and_round_trips_through_persistence() {
    let workspace = workspace_key();
    in_owner(|owner| {
        let services = services();
        let state = Rc::new(GitState::new(owner));
        state.apply_snapshot(publication(GitScope {
            workspace: workspace.clone(),
            request: 5,
            incarnation: 1,
        }));
        let tabs = GitTabs::new(state, services);
        let item = item(GitTab::Graph(workspace.clone()));
        assert_eq!(item.key().kind, KIND);
        assert_eq!(
            item.key().key,
            serde_json::to_string(&workspace).expect("workspace serializes")
        );
        assert!(item.payload::<GitTab>().is_some());

        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = tab_cx(&bus, &commands);
        let parts = tabs.presentation(&cx, &item).expect("a Git tab");
        assert_eq!(parts.title, "Git");

        let saved = tabs.save(&SaveCx { tab: cx }, &item).expect("saved");
        assert_eq!(saved.kind, KIND);
        let restored = tabs
            .restore(
                &RestoreCx {
                    tab: cx,
                    workspace: &workspace,
                },
                saved.clone(),
            )
            .expect("restored into its workspace");
        assert_eq!(restored, item);

        let other = workspace_key();
        assert!(
            tabs.restore(
                &RestoreCx {
                    tab: cx,
                    workspace: &other,
                },
                saved,
            )
            .is_none(),
            "a saved tab does not restore into another workspace"
        );
    });
}

#[test]
fn a_publication_lands_in_plugin_state() {
    let workspace = workspace_key();
    in_owner(|owner| {
        let state = GitState::new(owner);
        let scope = GitScope {
            workspace: workspace.clone(),
            request: 5,
            incarnation: 1,
        };
        state.apply_snapshot(publication(scope.clone()));
        assert_eq!(state.scope(), Some(scope.clone()));
        assert_eq!(state.view().generation, 1);

        let stale = GitScope {
            request: 4,
            ..scope.clone()
        };
        state.apply_frame(publication(stale), false);
        assert_eq!(
            state.scope(),
            Some(scope.clone()),
            "a stale frame keeps the accepted view"
        );

        state.apply_frame(publication(scope.clone()), true);
        assert_eq!(state.scope(), Some(scope));
    });
}

#[test]
fn an_offline_frame_is_idle_and_leaves_state_empty() {
    in_owner(|owner| {
        let state = Rc::new(GitState::new(owner));
        let frame = GitFrame::new(state.clone(), None);
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let cx = FrameCx {
            host: host_facts(),
            bus: &bus,
            commands: &commands,
        };
        for phase in FramePhase::ORDER {
            assert_eq!(frame.frame(&cx, phase), FrameOutcome::IDLE);
        }
        assert!(state.scope().is_none());
    });
}

#[test]
fn a_git_tab_grows_a_native_body_and_rebinds_its_tile() {
    let workspace = workspace_key();
    in_owner(|owner| {
        let services = services();
        let state = Rc::new(GitState::new(owner));
        let scope = GitScope {
            workspace: workspace.clone(),
            request: 5,
            incarnation: 1,
        };
        state.apply_snapshot(publication(scope.clone()));
        let tabs = GitTabs::new(state, services);
        assert!(matches!(tabs.body(), Body::Native(_)));
        let item = item(GitTab::Graph(workspace));
        let tab = item.payload::<GitTab>().expect("Git payload");
        assert!(tab.tile(&scope).is_some());
    });
}
