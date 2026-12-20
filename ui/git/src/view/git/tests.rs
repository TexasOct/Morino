use std::{collections::HashMap, sync::Arc, time::SystemTime};

use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root};
use octarium_api::{BackendId, ServiceId, WorkspaceKey, git::*};
use octarium_domain::{settings::locale::SupportedLocale, workspace::WorkspaceId};

use super::*;
use crate::pane::{GitPaneBinding, GitPaneStore, GitPaneView};

mod authority;

fn path(name: &str, index: GitChange, worktree: GitChange) -> GitPathStatus {
    GitPathStatus {
        path: GitPath::new(name.as_bytes().to_vec()).unwrap(),
        original_path: None,
        index,
        worktree,
        conflicted: false,
        submodule: None,
        index_lines: None,
        worktree_lines: None,
    }
}
fn model() -> GitView {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("git-view").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let repository = GitRepository {
        common_directory: "/repo/.git".into(),
        git_directory: "/repo/.git".into(),
        worktree_root: "/repo".into(),
        workspace_root: "/repo".into(),
    };
    let snapshot = GitSnapshot {
        status: GitStatus {
            head: GitHead {
                branch: Some("main".into()),
                oid: Some("abcdef1234567890".into()),
                ..Default::default()
            },
            paths: vec![
                path("src/b.rs", GitChange::Modified, GitChange::Modified),
                path("src/a.rs", GitChange::Unchanged, GitChange::Untracked),
                path("conflict.rs", GitChange::Unmerged, GitChange::Unmerged),
            ],
        },
        log: vec![octarium_api::git::GitCommit {
            oid: "abcdef1234567890".into(),
            parents: Vec::new(),
            author: "Ada Lovelace".into(),
            committed_at: 0,
            subject: "history subject".into(),
        }],
        ..Default::default()
    };
    GitView {
        scope: Some(GitScope {
            workspace: workspace.clone(),
            request: 1,
            incarnation: 1,
        }),
        generation: 7,
        overview: Some(Arc::new(
            octarium_api::observe::resources::GitOverview::Repository {
                repository: repository.clone(),
                status: snapshot.status.clone(),
            },
        )),
        presence: GitPresence::Repository,
        snapshot: Some(Arc::new(GitObservation {
            workspace,
            service: ServiceId {
                backend: BackendId::parse("git-view").unwrap(),
                epoch: 1,
            },
            repository,
            revision: 1,
            observed_at: SystemTime::UNIX_EPOCH,
            value: snapshot,
        })),
        ..Default::default()
    }
}
thread_local! {
    static MODEL: RefCell<Option<Signal<GitView>>> = const { RefCell::new(None) };
    static BLOCKED: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
    static TILE: RefCell<Option<Signal<Option<tiled::GitTile>>>> = const { RefCell::new(None) };
    static PANE: RefCell<Option<GitPaneBinding>> = const { RefCell::new(None) };
    static COPY: RefCell<Option<Signal<Rc<RefCell<I18n>>>>> = const { RefCell::new(None) };
    static STEP: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static FEEDBACK: RefCell<Vec<octarium_i18n::message::UiText>> = const { RefCell::new(Vec::new()) };
    static INTENTS: RefCell<Vec<GitIntent>> = const { RefCell::new(Vec::new()) };
    static REFUSE_NEXT: RefCell<Option<String>> = const { RefCell::new(None) };
    static HEADER_WIDTH: RefCell<Option<Signal<f32>>> = const { RefCell::new(None) };
    static HEADER_SUMMARY: RefCell<Option<Signal<Option<crate::reader::WorkspaceGitSummary>>>> = const { RefCell::new(None) };
    static HEADER_HEAD: RefCell<Option<Signal<Option<GitHead>>>> = const { RefCell::new(None) };
    static HEADER_COUNT: RefCell<Option<Signal<Option<usize>>>> = const { RefCell::new(None) };
    static HEADER_CONNECTED: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
    static HEADER_PANE: RefCell<Option<GitPaneBinding>> = const { RefCell::new(None) };
    static HEADER_ACTIVATIONS: RefCell<usize> = const { RefCell::new(0) };
}
#[component]
fn Fixture() -> impl IntoElement {
    build_fixture(false)
}

#[component]
fn TiledFixture() -> impl IntoElement {
    build_fixture(true)
}

#[component]
fn HeaderFixture() -> impl IntoElement {
    use crate::reader::WorkspaceGitSummary;
    let workspace = WorkspaceKey {
        backend: BackendId::parse("git-header").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let panes = GitPaneStore::new(&nsh_core::prelude::Owner::current());
    let pane = GitPaneBinding::new(workspace, panes);
    HEADER_PANE.with(|slot| *slot.borrow_mut() = Some(pane.clone()));
    let width = signal(900.0_f32);
    HEADER_WIDTH.with(|slot| *slot.borrow_mut() = Some(width));
    let summary = signal(Some(WorkspaceGitSummary {
        branch: Some("main".into()),
        worktree: "/repo-wt".into(),
        linked_worktree: true,
    }));
    HEADER_SUMMARY.with(|slot| *slot.borrow_mut() = Some(summary));
    let head = signal(Some(GitHead {
        branch: Some("main".into()),
        oid: Some("a".repeat(40)),
        ..Default::default()
    }));
    HEADER_HEAD.with(|slot| *slot.borrow_mut() = Some(head));
    let count = signal(Some(3_usize));
    HEADER_COUNT.with(|slot| *slot.borrow_mut() = Some(count));
    let connected = signal(true);
    HEADER_CONNECTED.with(|slot| *slot.borrow_mut() = Some(connected));
    HEADER_ACTIVATIONS.with(|slot| *slot.borrow_mut() = 0);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only();
    let header = super::header::GitHeader {
        pane,
        copy,
        width: computed(move || width.get()),
        summary: computed(move || summary.get()),
        head: computed(move || head.get()),
        changed_paths: computed(move || count.get()),
        connected: computed(move || connected.get()),
        link_phase: computed(move || {
            if connected.get() {
                octarium_ui_surface::plugin::LinkPhase::Connected
            } else {
                octarium_ui_surface::plugin::LinkPhase::Disconnected
            }
        }),
        composing: computed(|| false),
        blocked: computed(|| false),
        activate: Rc::new(|| HEADER_ACTIVATIONS.with(|slot| *slot.borrow_mut() += 1)),
    };
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(super::header::leading(header.clone()))
        .child(super::header::badge(header))
        .child(
            style::action()
                .label("Fixture step")
                .on_press(|| {
                    STEP.with(|slot| {
                        if let Some(step) = slot.borrow_mut().take() {
                            step();
                        }
                    });
                })
                .child(text("Fixture step")),
        )
}

fn build_fixture(tiled: bool) -> impl IntoElement {
    provide_context(crate::view::GitFeedback(Rc::new(|message, _level| {
        FEEDBACK.with(|slot| slot.borrow_mut().push(message));
    })));
    let model = signal(model());
    MODEL.with(|slot| *slot.borrow_mut() = Some(model));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    COPY.with(|slot| *slot.borrow_mut() = Some(copy));
    let submit: Submit = Rc::new(|intent| {
        INTENTS.with(|slot| slot.borrow_mut().push(intent));
        REFUSE_NEXT
            .with(|slot| slot.borrow_mut().take())
            .map_or(Ok(()), Err)
    });
    let surface = if tiled {
        let tile = signal(None::<tiled::GitTile>);
        TILE.with(|slot| *slot.borrow_mut() = Some(tile));
        let workspace = model
            .with_untracked(|m| m.scope.as_ref().map(|scope| scope.workspace.clone()))
            .expect("fixture workspace");
        let panes = GitPaneStore::new(&nsh_core::prelude::Owner::current());
        let pane = GitPaneBinding::new(workspace, panes);
        PANE.with(|slot| *slot.borrow_mut() = Some(pane.clone()));
        let open_pane = pane.clone();
        GitDockProps {
            model: model.into(),
            composing: computed(|| false),
            blocked: computed(|| false),
            tile: computed(move || tile.get()),
            pane: pane.clone(),
            submit,
            active: computed(|| true),
            maximized: computed(|| false),
            controls: tiled::TileControls {
                open: Rc::new(move |scope, target| {
                    open_pane.update(|pane| {
                        pane.view = GitPaneView::Graph;
                        pane.selected = target.clone();
                    });
                    tile.set(Some(tiled::GitTile { scope, target }))
                }),
                open_worktree: Rc::new(|_| {}),
                toggle_maximized: Rc::new(|| {}),
            },
            copy: copy.read_only(),
        }
        .mount()
    } else {
        drawer_fixture(model, submit, copy.read_only())
    };
    view().flex_col().w_full().h_full().child(surface).child(
        style::action()
            .label("Fixture step")
            .on_press(|| {
                STEP.with(|slot| {
                    if let Some(step) = slot.borrow_mut().take() {
                        step();
                    }
                })
            })
            .child(text("Fixture step")),
    )
}

fn install_tile(scope: crate::reader::GitScope, target: Option<GitCommitTarget>) {
    PANE.with(|slot| {
        if let Some(pane) = slot.borrow().as_ref() {
            pane.update(|pane| {
                pane.view = GitPaneView::Graph;
                pane.selected = target.clone();
            });
        }
    });
    TILE.with(|slot| {
        slot.borrow()
            .unwrap()
            .set(Some(tiled::GitTile { scope, target }));
    });
}

fn drawer_fixture(model: Signal<GitView>, submit: Submit, copy: GitCopy) -> AnyElement {
    let block = signal(false);
    BLOCKED.with(|slot| *slot.borrow_mut() = Some(block));
    let blocked = computed(move || block.get());
    let visible = computed(|| true);
    git_panel_localized(model.into(), submit, blocked, visible, copy).into_element()
}
#[test]
fn mounted_sidebar_reports_admission_failure_through_window_feedback() {
    const BUSY: &str = "Fixture Git mailbox unavailable";
    let mut ui = Mounted::new();
    let refresh = ui.target("Refresh");
    REFUSE_NEXT.with(|slot| *slot.borrow_mut() = Some(BUSY.into()));
    ui.press(refresh);
    assert!(!ui.has(BUSY));
    FEEDBACK.with(|slot| {
        assert_eq!(
            slot.borrow().as_slice(),
            &[octarium_i18n::message::UiText::verbatim(BUSY)]
        )
    });
    ui.press(refresh);
    assert!(!ui.has(BUSY));
    FEEDBACK.with(|slot| assert_eq!(slot.borrow().len(), 1));
    INTENTS.with(|slot| {
        assert!(
            slot.borrow()
                .iter()
                .rev()
                .take(2)
                .all(|i| matches!(i.action, GitAction::Observe))
        );
    });

    REFUSE_NEXT.with(|slot| *slot.borrow_mut() = Some(BUSY.into()));
    ui.press(refresh);
    FEEDBACK.with(|slot| assert_eq!(slot.borrow().len(), 2));
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow()
                .unwrap()
                .update(|m| m.scope.as_mut().unwrap().incarnation += 1);
        })
    });
    assert!(!ui.has(BUSY));
}

#[test]
fn tiled_graph_reloads_once_after_repository_authority_returns() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    assert_eq!(
        INTENTS.with(|slot| std::mem::take(&mut *slot.borrow_mut()).len()),
        1
    );
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.generation += 1;
                m.overview = None;
                m.presence = GitPresence::Failed;
            })
        })
    });
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.presence = GitPresence::Repository;
                m.overview = model().overview;
            })
        })
    });
    INTENTS.with(|slot| {
        let intents = std::mem::take(&mut *slot.borrow_mut());
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].generation, 8);
        assert!(matches!(&intents[0].action, GitAction::Graph(query) if query.cursor.is_none()));
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.generation += 1;
                m.graph_error = Some("Fixture graph failure".into());
            })
        })
    });
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn tiled_switching_views_pulls_the_visible_records_again() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    let take = || INTENTS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    let settle = |ui: &mut Mounted| {
        ui.update(|| {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    m.loading = false;
                    m.generation += 1;
                })
            })
        });
    };
    let intents = take();
    assert_eq!(intents.len(), 1);
    assert!(matches!(&intents[0].action, GitAction::Graph(query) if !query.topology));

    settle(&mut ui);
    ui.set_view(GitPaneView::Topology);
    let intents = take();
    assert_eq!(intents.len(), 1);
    assert!(matches!(&intents[0].action, GitAction::Graph(query) if query.topology));

    settle(&mut ui);
    ui.set_view(GitPaneView::Graph);
    let intents = take();
    assert_eq!(intents.len(), 1);
    assert!(matches!(&intents[0].action, GitAction::Graph(query) if !query.topology));
}

#[test]
fn tiled_topology_waits_for_the_reader_and_recovers_with_repository_authority() {
    let mut ui = Mounted::mount(true);
    let update_git =
        |change: fn(&mut GitView)| move || MODEL.with(|slot| slot.borrow().unwrap().update(change));
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        model.update(|m| m.loading = true);
        install_tile(scope, None);
    });
    ui.set_view(GitPaneView::Topology);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));

    let expect_topology = |generation| {
        INTENTS.with(|slot| {
            let intents = std::mem::take(&mut *slot.borrow_mut());
            assert_eq!(intents.len(), 1);
            assert_eq!(intents[0].generation, generation);
            assert!(matches!(&intents[0].action, GitAction::Graph(query) if query.topology));
        })
    };
    ui.update(update_git(|git| {
        git.loading = false;
        git.generation = 8;
    }));
    expect_topology(8);
    ui.update(update_git(|git| {
        git.topology_error = Some("Fixture topology failure".into());
        git.generation = 9;
    }));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.press(ui.target("Refresh"));
    expect_topology(9);

    ui.update(update_git(|git| {
        git.overview = None;
        git.presence = GitPresence::Failed;
        git.generation = 10;
    }));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(update_git(|git| {
        git.overview = model().overview;
        git.presence = GitPresence::Repository;
    }));
    expect_topology(10);
}

#[test]
fn tiled_topology_rail_scrolls_and_keeps_branch_rows_inside_it() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = m.snapshot.as_ref().unwrap();
                let nodes = (0..40)
                    .map(|index| GitBranchNode {
                        branch: GitBranch {
                            reference: format!("refs/heads/branch-{index:02}"),
                            oid: format!("{:040x}", index + 1),
                            current: index == 0,
                            upstream: None,
                            symbolic_target: None,
                            remote: false,
                        },
                        tip: snapshot.value.log[0].clone(),
                        parent: None,
                        base: None,
                        ahead: Some(0),
                        behind: Some(index as u64),
                        commits: Vec::new(),
                    })
                    .collect();
                m.topology = Some(Arc::new(GitObservation {
                    workspace: snapshot.workspace.clone(),
                    service: snapshot.service.clone(),
                    repository: snapshot.repository.clone(),
                    revision: 3,
                    observed_at: snapshot.observed_at,
                    value: GitBranchTopology {
                        baseline: Some("refs/heads/branch-00".into()),
                        nodes,
                        worktrees: Vec::new(),
                        limited: false,
                    },
                }));
            })
        })
    });
    ui.set_view(GitPaneView::Topology);

    let rail = ui.marker("git-topology-rail");
    let branches = ui.marker("git-topology-branches");
    let rail_height = ui
        .core
        .measure(rail)
        .expect("rail layout")
        .frame
        .size
        .height
        .0;
    let heading = ui.marker("git-topology-rail-heading");
    let heading_height = ui
        .core
        .measure(heading)
        .expect("rail heading layout")
        .frame
        .size
        .height
        .0;
    let viewport = ui
        .core
        .measure(branches)
        .expect("branch scroll layout")
        .frame
        .size;
    let content = ui.scroll_content[&branches];
    assert!(heading_height > 0.0);
    assert!(
        (viewport.height.0 + heading_height - rail_height).abs() <= 1.0,
        "the list scrolls within the space below the fixed heading"
    );
    assert!(
        content.height.0 > viewport.height.0,
        "many branches make the rail scrollable"
    );
    assert!(
        content.width.0 <= viewport.width.0 + 0.5,
        "a branch row never overflows the rail horizontally"
    );
}

#[test]
fn tiled_topology_shows_branch_rank_and_derivation_inside_the_rail() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = m.snapshot.as_ref().unwrap();
                let base = snapshot.value.log[0].clone();
                let tip = GitCommit {
                    oid: "b".repeat(40),
                    parents: vec![base.oid.clone()],
                    author: "Ada".into(),
                    committed_at: 0,
                    subject: "topic tip".into(),
                };
                let main = GitBranch {
                    reference: "refs/heads/main".into(),
                    oid: base.oid.clone(),
                    current: false,
                    upstream: Some("refs/remotes/origin/main".into()),
                    symbolic_target: None,
                    remote: false,
                };
                let topic = GitBranch {
                    reference: "refs/heads/octarium/topic".into(),
                    oid: tip.oid.clone(),
                    current: true,
                    upstream: None,
                    symbolic_target: None,
                    remote: false,
                };
                m.topology = Some(Arc::new(GitObservation {
                    workspace: snapshot.workspace.clone(),
                    service: snapshot.service.clone(),
                    repository: snapshot.repository.clone(),
                    revision: 3,
                    observed_at: snapshot.observed_at,
                    value: GitBranchTopology {
                        baseline: Some("refs/heads/main".into()),
                        nodes: vec![
                            GitBranchNode {
                                branch: main,
                                tip: base.clone(),
                                parent: None,
                                base: None,
                                ahead: Some(0),
                                behind: Some(0),
                                commits: vec![base.clone()],
                            },
                            GitBranchNode {
                                branch: topic,
                                tip: tip.clone(),
                                parent: Some("refs/heads/main".into()),
                                base: Some(base),
                                ahead: Some(2),
                                behind: Some(1),
                                commits: vec![tip],
                            },
                        ],
                        worktrees: Vec::new(),
                        limited: false,
                    },
                }));
            })
        })
    });
    ui.set_view(GitPaneView::Topology);
    // The rail names the parent and keeps the divergence readable.
    assert!(ui.has("From"));
    assert!(ui.has("octarium/topic"));
    ui.press(ui.target("octarium/topic"));
    // The detail explains the same relationship with words, not just colours.
    assert!(ui.has("Ahead"));
    assert!(ui.has("Behind"));
    assert!(ui.has("Merge base"));
    let branches = ui.marker("git-topology-branches");
    let viewport = ui
        .core
        .measure(branches)
        .expect("branch scroll layout")
        .frame
        .size;
    assert!(ui.scroll_content[&branches].width.0 <= viewport.width.0 + 0.5);
}

#[test]
fn tiled_diff_preview_switches_layout_without_reading_git_again() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(1280.0), Points(900.0)));
    let file_path = "src/lib.rs";
    ui.update(move || {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let tile = model.with_untracked(|m| {
            let page = m.snapshot.as_ref().unwrap();
            tiled::GitTile {
                scope: m.scope.clone().unwrap(),
                target: Some(GitCommitTarget {
                    workspace: page.workspace.clone(),
                    service: page.service.clone(),
                    repository: page.repository.clone(),
                    commit: page.value.log[0].clone(),
                    range_base: None,
                }),
            }
        });
        let target = tile.target.clone().unwrap();
        let file = GitCommitFile {
            path: GitPath::new(file_path.as_bytes()).unwrap(),
            original_path: None,
            change: GitChange::Modified,
            old_mode: "100644".into(),
            new_mode: "100644".into(),
            old_oid: "a".repeat(40),
            new_oid: "b".repeat(40),
        };
        model.update(|m| {
            m.target = Some(target.clone());
            m.changes = Some(Arc::new(GitCommitChanges {
                commit: target.commit.clone(),
                base: None,
                files: vec![file.clone()],
                parent_commits: Vec::new(),
                author_email: "author@example.com".into(),
                body: String::new(),
                refs: Vec::new(),
                lines: vec![Some(GitLineStats {
                    added: 1,
                    removed: 1,
                })],
            }));
            m.diff = Some(Arc::new(GitCommitDiff {
                oid: target.commit.oid.clone(),
                base: None,
                file: file.clone(),
                content: GitDiffContent::Text(
                    "@@ -1,3 +1,3 @@\n-old\n+new\n context\n same\n".into(),
                ),
            }));
        });
        install_tile(tile.scope, tile.target);
    });
    ui.update_pane(move |pane| {
        pane.view = GitPaneView::Graph;
        pane.preview_open = true;
        pane.preview_maximized = false;
        pane.diff_height = Some(300.0);
        let target = pane.selected.clone().unwrap();
        let file = GitCommitFile {
            path: GitPath::new(file_path.as_bytes()).unwrap(),
            original_path: None,
            change: GitChange::Modified,
            old_mode: "100644".into(),
            new_mode: "100644".into(),
            old_oid: "a".repeat(40),
            new_oid: "b".repeat(40),
        };
        pane.files.history = Some(crate::pane::GitHistoryFile { target, file });
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let preview = ui.marker("git-diff-preview");
    let first_height = ui
        .core
        .measure(preview)
        .expect("preview layout")
        .frame
        .size
        .height
        .0;
    assert!(first_height >= 250.0);
    let _ = ui.target("Copy file path");
    ui.press(ui.target("Toggle side-by-side diff"));
    assert!(ui.marker_opt("git-diff-native").is_some());
    let native = ui.marker("git-diff-native");
    assert!(ui.core.measure(native).is_some());
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    // Maximizing keeps the preview and hides the log column without a read.
    ui.press(ui.target("Maximize diff preview"));
    assert!(ui.pane_state().preview_maximized);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.press(ui.target("Restore diff preview"));
    assert!(!ui.pane_state().preview_maximized);
    // Closing the preview keeps the file selection and reads nothing new.
    ui.press(ui.target("Close preview"));
    let pane = ui.pane_state();
    assert!(!pane.preview_open);
    assert!(pane.files.history.is_some());
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn tiled_graph_continuation_failure_requires_explicit_retry() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        MODEL.with(|slot| {
            let scope = slot
                .borrow()
                .unwrap()
                .with_untracked(|m| m.scope.clone().unwrap());
            install_tile(scope, None);
        })
    });
    let cursor = INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        assert_eq!(intents.len(), 1);
        let GitAction::Graph(query) = intents.pop().unwrap().action else {
            panic!("expected graph query")
        };
        GitGraphCursor {
            filter: query.filter,
            tips: vec!["a".repeat(40)],
            offset: 1,
        }
    });
    let fixture_cursor = cursor.clone();
    ui.update(move || {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = m.snapshot.as_ref().unwrap();
                let commit = GitCommit {
                    oid: fixture_cursor.tips[0].clone(),
                    subject: "retained graph page".into(),
                    ..snapshot.value.log[0].clone()
                };
                m.graph_filter = Some(fixture_cursor.filter.clone());
                m.graph = Some(Arc::new(GitObservation {
                    workspace: snapshot.workspace.clone(),
                    service: snapshot.service.clone(),
                    repository: snapshot.repository.clone(),
                    revision: 2,
                    observed_at: snapshot.observed_at,
                    value: GitGraphPage {
                        branches: vec![],
                        commits: vec![commit],
                        next: Some(fixture_cursor),
                        topology: None,
                        tags: Vec::new(),
                        authors: Vec::new(),
                    },
                }));
            })
        })
    });
    INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        // Auto-selection reads the first commit; the short page also reaches
        // the load-more edge immediately, admitting the continuation once.
        assert_eq!(intents.len(), 2);
        assert!(matches!(
            &intents[0].action,
            GitAction::Changes(target) if target.commit.subject == "retained graph page"
        ));
        assert!(matches!(
            &intents[1].action,
            GitAction::Graph(q) if q.cursor.is_some()
        ));
        intents.clear();
    });
    let list = *ui.load_more_lists.last().expect("graph list");
    assert!(!ui.has("Load more commits"));
    let expect_continuation = || {
        INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        assert_eq!(intents.len(), 1);
        assert!(matches!(intents.pop().unwrap().action, GitAction::Graph(q) if q.cursor.as_ref() == Some(&cursor) && q.filter == cursor.filter));
    })
    };
    // The automatic continuation already admitted its one cursor request; a
    // failure on the next page keeps the accepted rows and requires an
    // explicit retry instead of looping at the scroll edge.
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.generation += 1;
                m.graph_error = Some("Fixture page failure".into());
            })
        })
    });
    let _ = ui
        .core
        .component_event(list, EventKind::LoadMore, &EventPayload::None);
    ui.commit();
    assert!(ui.has("retained graph page"));
    assert!(!ui.has("Fixture page failure"));
    FEEDBACK.with(|slot| {
        assert!(
            slot.borrow()
                .contains(&octarium_i18n::message::UiText::verbatim(
                    "Fixture page failure"
                ))
        );
    });
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.press(ui.target("Retry loading commits"));
    expect_continuation();

    // A scroll edge reached during another read is replayed exactly once.
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.loading = true;
                m.graph_error = None;
                Arc::make_mut(m.graph.as_mut().unwrap()).revision += 1;
            })
        })
    });
    for _ in 0..2 {
        ui.core
            .component_event(list, EventKind::LoadMore, &EventPayload::None);
        ui.commit();
    }
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(|| MODEL.with(|slot| slot.borrow().unwrap().update(|m| m.loading = false)));
    expect_continuation();
}

#[test]
fn tiled_graph_row_click_selects_commit_and_reads_changes_in_the_same_pane() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(1280.0), Points(800.0)));
    ui.update(|| {
        let scope = MODEL.with(|slot| {
            slot.borrow()
                .unwrap()
                .with_untracked(|m| m.scope.clone().unwrap())
        });
        install_tile(scope, None);
    });
    ui.commit();
    assert!(ui.has("Commit"));
    assert!(!ui.has("No commits yet"));
    let query = INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        assert_eq!(intents.len(), 1);
        let GitAction::Graph(query) = intents.pop().unwrap().action else {
            panic!("expected graph query")
        };
        query
    });
    let clicked = "a".repeat(40);
    let subject = "graph-only commit";
    ui.update({
        let clicked = clicked.clone();
        move || {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    let snapshot = m.snapshot.as_ref().unwrap();
                    let older = GitCommit {
                        oid: "b".repeat(40),
                        subject: "older commit".into(),
                        ..snapshot.value.log[0].clone()
                    };
                    let commit = GitCommit {
                        oid: clicked,
                        parents: vec![older.oid.clone()],
                        subject: subject.into(),
                        ..older.clone()
                    };
                    m.graph_filter = Some(query.filter);
                    m.graph = Some(Arc::new(GitObservation {
                        workspace: snapshot.workspace.clone(),
                        service: snapshot.service.clone(),
                        repository: snapshot.repository.clone(),
                        revision: 2,
                        observed_at: snapshot.observed_at,
                        value: GitGraphPage {
                            branches: vec![],
                            commits: vec![older, commit],
                            next: None,
                            topology: None,
                            tags: Vec::new(),
                            authors: Vec::new(),
                        },
                    }));
                })
            })
        }
    });
    // The newest row is selected automatically and its changes are admitted.
    INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        assert_eq!(intents.len(), 1);
        assert!(matches!(&intents[0].action, GitAction::Changes(_)));
        intents.clear();
    });
    let header = ui.exact_text_bounds("Commit");
    let row_subject = ui.text_bounds(subject);
    assert!(header.page.y.0 < row_subject.page.y.0);
    let row_label = format!("{subject} · {}", head::short_oid(&clicked));
    ui.press(ui.target(&row_label));
    let pane = ui.pane_state();
    assert_eq!(pane.selected.unwrap().commit.oid, clicked);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            &intents[0].action,
            GitAction::Changes(target) if target.commit.oid == clicked
        ));
    });
    // A single click keeps the log; double click asks for the file preview.
    assert!(ui.labels.values().any(|label| label == &row_label));
    ui.press_with_clicks(ui.target(&row_label), 2);
    let pane = ui.pane_state();
    assert!(pane.preview_open);
    assert_eq!(pane.selected.unwrap().commit.oid, clicked);
}

#[test]
fn graph_preserves_subject_space_and_observed_refs_at_the_table_breakpoint() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    let filter = INTENTS.with(|slot| match slot.borrow_mut().pop().unwrap().action {
        GitAction::Graph(query) => query.filter,
        _ => panic!("expected graph query"),
    });
    ui.update_pane(|pane| pane.inspector_collapsed = true);
    let subject = "A long graph row that leaves room for the title while displaying branch labels";
    ui.update(move || {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = m.snapshot.as_ref().unwrap();
                let oid = snapshot.value.log[0].oid.clone();
                let mut commit = snapshot.value.log[0].clone();
                commit.subject = subject.into();
                m.graph_filter = Some(filter);
                m.graph = Some(Arc::new(GitObservation {
                    workspace: snapshot.workspace.clone(),
                    service: snapshot.service.clone(),
                    repository: snapshot.repository.clone(),
                    revision: 2,
                    observed_at: snapshot.observed_at,
                    value: GitGraphPage {
                        branches: ["refs/heads/main", "refs/remotes/origin/main"]
                            .map(|reference| GitBranch {
                                reference: reference.into(),
                                oid: oid.clone(),
                                current: reference.starts_with("refs/heads/"),
                                upstream: None,
                                symbolic_target: None,
                                remote: reference.starts_with("refs/remotes/"),
                            })
                            .into(),
                        commits: vec![commit],
                        next: None,
                        topology: None,
                        tags: Vec::new(),
                        authors: Vec::new(),
                    },
                }));
            })
        });
    });
    INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        assert_eq!(intents.len(), 1);
        assert!(matches!(&intents[0].action, GitAction::Changes(_)));
        intents.clear();
    });
    for width in [620.0, 680.0, 740.0, 800.0] {
        ui.core
            .set_viewport(Size::new(Points(width), Points(700.0)));
        ui.commit();
        let heading = ui.exact_text_bounds("Commit");
        // Each ref is now its own icon pill: icon plus insets sit between the
        // column edge and the first glyph.
        let head_ref = ui.exact_text_bounds_below("main", heading.page.y.0);
        let origin_ref = ui.exact_text_bounds_below("origin/main", heading.page.y.0);
        let title = ui.text_bounds(subject);
        // The filter toolbar also has an Author label above the column headers.
        let author_heading = ui.exact_text_bounds_below("Author", heading.page.y.0 - 1.);
        let author = ui.exact_text_bounds_below("Ada Lovelace", heading.page.y.0);
        assert!((head_ref.page.x.0 - heading.page.x.0).abs() <= 26.0);
        assert!(origin_ref.page.x.0 > head_ref.page.x.0);
        assert!(author.page.x.0 >= author_heading.page.x.0);
        assert!(author.page.x.0 - author_heading.page.x.0 <= 28.0);
        assert!(title.page.x.0 + title.frame.size.width.0 <= author_heading.page.x.0);
        // Ref chips carry their own icon and insets, so the subject keeps a
        // little less room than a single joined label.
        assert!(title.frame.size.width.0 >= 120.0, "{title:?} at {width}");
    }
    ui.core
        .set_viewport(Size::new(Points(619.0), Points(700.0)));
    ui.commit();
    assert!(ui.text_bounds(subject).frame.size.width.0 > 250.0);
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                if let octarium_api::observe::resources::GitOverview::Repository {
                    status, ..
                } = Arc::make_mut(m.overview.as_mut().unwrap())
                {
                    status.head.branch = None;
                }
            })
        })
    });
    assert!(ui.exact_text_bounds("HEAD").frame.size.width.0 > 0.0);
    assert!(ui.exact_text_bounds("main").frame.size.width.0 > 0.0);
    assert!(ui.exact_text_bounds("origin/main").frame.size.width.0 > 0.0);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn tiled_narrow_pane_steps_between_log_inspector_and_diff() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(360.0), Points(700.0)));
    let file_path = "packages/one-very-long-section/src/an-unusually-long-file-for-diff-layout.rs";
    ui.update(move || {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let tile = model.with_untracked(|m| {
            let page = m.snapshot.as_ref().unwrap();
            tiled::GitTile {
                scope: m.scope.clone().unwrap(),
                target: Some(GitCommitTarget {
                    workspace: page.workspace.clone(),
                    service: page.service.clone(),
                    repository: page.repository.clone(),
                    commit: page.value.log[0].clone(),
                    range_base: None,
                }),
            }
        });
        let target = tile.target.clone().unwrap();
        let file = GitCommitFile {
            path: GitPath::new(file_path.as_bytes()).unwrap(),
            original_path: None,
            change: GitChange::Modified,
            old_mode: "100644".into(),
            new_mode: "100644".into(),
            old_oid: "b".repeat(40),
            new_oid: "c".repeat(40),
        };
        model.update(|m| {
            m.changes = Some(Arc::new(GitCommitChanges {
                commit: target.commit.clone(),
                base: None,
                files: vec![file.clone()],
                parent_commits: Vec::new(),
                author_email: String::new(),
                body: String::new(),
                refs: Vec::new(),
                lines: vec![Some(GitLineStats {
                    added: 12,
                    removed: 4,
                })],
            }));
            m.diff = Some(Arc::new(GitCommitDiff {
                oid: target.commit.oid.clone(),
                base: None,
                file: file.clone(),
                content: GitDiffContent::Text("@@ -1 +1 @@\n-old\n+new\n".into()),
            }));
            m.target = Some(target.clone());
        });
        install_tile(tile.scope, tile.target);
    });
    ui.update_pane(|pane| {
        pane.view = GitPaneView::Graph;
        pane.inspector_open = true;
        pane.preview_open = false;
    });
    // Narrow starts in the inspector stage once opened.
    let file_row = format!("Modified · {file_path}");
    let _ = ui.target(&file_row);
    ui.press(ui.target(&file_row));
    let pane = ui.pane_state();
    assert!(pane.preview_open);
    assert!(pane.files.history.is_some());
    // The diff preview becomes the narrow stage and keeps the file controls.
    assert!(ui.marker_opt("git-diff-preview").is_some());
    assert!(ui.has(file_path));
    assert!(ui.target("Copy file path") != 0);
    // Escape or the close button returns to the inspector, then to the log.
    ui.press(ui.target("Close preview"));
    assert!(!ui.pane_state().preview_open);
    assert!(ui.pane_state().inspector_open);
    ui.press(ui.target("Back to commit log"));
    assert!(!ui.pane_state().inspector_open);
    assert!(ui.has("history subject"));
}

#[test]
fn tiled_inspector_reads_latest_target_when_competing_read_settles() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let (scope, older, latest) = model.with_untracked(|m| {
            let page = m.snapshot.as_ref().unwrap();
            let older = GitCommitTarget {
                workspace: page.workspace.clone(),
                service: page.service.clone(),
                repository: page.repository.clone(),
                commit: page.value.log[0].clone(),
                range_base: None,
            };
            let mut latest = older.clone();
            latest.commit.oid = "a".repeat(40);
            latest.commit.subject = "latest selection".into();
            (m.scope.clone().unwrap(), older, latest)
        });
        model.update(|m| {
            m.loading = true;
            m.generation = 8;
            m.target = Some(older.clone());
            Arc::make_mut(m.snapshot.as_mut().unwrap())
                .value
                .log
                .push(latest.commit.clone());
        });
        install_tile(scope.clone(), Some(older));
        install_tile(scope, Some(latest));
    });
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(|| MODEL.with(|slot| slot.borrow().unwrap().update(|m| m.loading = false)));
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].generation, 8);
        assert!(matches!(&intents[0].action, GitAction::Changes(target) if target.commit.subject == "latest selection"));
    });
    assert_eq!(INTENTS.with(|slot| slot.borrow().len()), 1);
}

#[test]
fn tiled_worktree_lists_each_path_once_without_empty_groups() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(1440.0), Points(900.0)));
    ui.update(|| {
        let scope = MODEL.with(|slot| {
            slot.borrow()
                .unwrap()
                .with_untracked(|m| m.scope.clone().unwrap())
        });
        install_tile(scope, None);
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                if let octarium_api::observe::resources::GitOverview::Repository {
                    status, ..
                } = Arc::make_mut(m.overview.as_mut().unwrap())
                {
                    status.paths = vec![
                        path("a.rs", GitChange::Unchanged, GitChange::Modified),
                        path("b.rs", GitChange::Unchanged, GitChange::Untracked),
                        path("c.rs", GitChange::Modified, GitChange::Unchanged),
                    ];
                }
            });
        });
    });
    ui.set_view(GitPaneView::Worktree);
    assert!(ui.has("Changed files 3"));
    assert!(!ui.has("Unstaged ("));
    assert!(!ui.has("Staged ("));
    assert!(ui.has("1 file"));
}

#[test]
fn tiled_worktree_fills_unified_viewport_in_order_without_opening_commit_preview() {
    let mut ui = Mounted::mount(true);
    ui.core.set_viewport(Size::new(Points(1440.), Points(900.)));
    ui.update(|| {
        let scope = MODEL.with(|slot| {
            slot.borrow()
                .unwrap()
                .with_untracked(|m| m.scope.clone().unwrap())
        });
        install_tile(scope, None);
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    ui.set_view(GitPaneView::Worktree);
    for i in 0..2 {
        let request = INTENTS.with(|slot| {
            let mut intents = std::mem::take(&mut *slot.borrow_mut());
            assert_eq!(intents.len(), 1);
            let GitAction::WorktreeDiff(request) = intents.remove(0).action else {
                panic!("expected workspace diff")
            };
            request
        });
        ui.update(move || {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    m.worktree_diff = Some(Arc::new(GitWorktreeDiff {
                        workspace: request.workspace,
                        repository: request.repository,
                        path: request.path,
                        side: request.side,
                        status_version: request.status_version,
                        ignore_whitespace: false,
                        content: GitDiffContent::Text(format!(
                            "@@ -1 +1 @@\n-old\n+fixture-add-{i}\n"
                        )),
                    }));
                })
            })
        });
    }
    assert!(ui.has("fixture-add-0"));
    assert!(ui.has("fixture-add-1"));
    assert!(!ui.pane_state().preview_open);
    ui.press(ui.target("Close preview"));
    assert!(ui.pane_state().worktree_closed);
    ui.set_view(GitPaneView::Graph);
    assert!(!ui.pane_state().preview_open);
}

#[test]
fn tiled_worktree_view_reads_selected_file_diff_and_persists_preferences() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(1280.0), Points(800.0)));
    let workspace;
    let repository;
    let status_version;
    let target_path = GitPath::new(b"src/b.rs".to_vec()).unwrap();
    ui.update(|| {
        let scope = MODEL.with(|slot| {
            let model = slot.borrow().unwrap();
            let scope = model.with_untracked(|m| m.scope.clone().unwrap());
            install_tile(scope.clone(), None);
            scope
        });
        let _ = scope;
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    (workspace, repository, status_version) = ui.read(|model| {
        model.with_untracked(|m| {
            let page = m.overview.as_deref().unwrap().repository().unwrap().clone();
            let version = m.displayed_status().unwrap().version();
            (m.scope.as_ref().unwrap().workspace.clone(), page, version)
        })
    });
    ui.update_pane({
        let path = target_path.clone();
        let repository = repository.clone();
        let pane_workspace = workspace.clone();
        move |pane| {
            pane.view = GitPaneView::Worktree;
            pane.preview_open = true;
            pane.files.worktree = Some(crate::pane::GitWorktreeFile {
                workspace: pane_workspace.clone(),
                repository,
                path,
                side: crate::pane::GitChangeSide::Unstaged,
                status_version,
            });
        }
    });
    let request = INTENTS.with(|slot| {
        let intents = std::mem::take(&mut *slot.borrow_mut());
        assert_eq!(intents.len(), 1);
        let GitAction::WorktreeDiff(request) = intents[0].action.clone() else {
            panic!("expected worktree diff request");
        };
        request
    });
    assert_eq!(request.path, target_path);
    assert_eq!(request.side, octarium_api::git::GitDiffSide::Unstaged);
    assert_eq!(request.status_version, status_version);
    assert!(!request.ignore_whitespace);
    ui.update({
        let workspace = workspace.clone();
        let repository = repository.clone();
        let path = target_path.clone();
        move || {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    m.worktree_diff = Some(Arc::new(GitWorktreeDiff {
                        workspace: workspace.clone(),
                        repository: repository.clone(),
                        path: path.clone(),
                        side: octarium_api::git::GitDiffSide::Unstaged,
                        status_version,
                        ignore_whitespace: false,
                        content: GitDiffContent::Sides {
                            before: "old\n".into(),
                            after: "new\n".into(),
                            patch: "@@ -1 +1 @@\n-old\n+new\n".into(),
                        },
                    }));
                })
            })
        }
    });
    assert!(ui.marker_opt("git-worktree-patch-toolbar").is_some());
    let content = ui.core.measure(ui.marker("git-worktree-view")).unwrap();
    let files = ui.core.measure(ui.marker("git-worktree-files")).unwrap();
    let status = ui.core.measure(ui.marker("git-worktree-status")).unwrap();
    let branches = ui.core.measure(ui.marker("git-branches")).unwrap();
    assert!(branches.frame.size.width.0 >= 182.);
    assert!(content.page.x.0 >= branches.page.x.0 + branches.frame.size.width.0 - 1.);
    assert!((files.page.x.0 - content.page.x.0 - content.frame.size.width.0).abs() <= 1.);
    assert!((files.page.y.0 - content.page.y.0).abs() <= 1.);
    assert!(files.frame.size.width.0 >= 282. && content.frame.size.height.0 > 600.);
    assert!(status.page.y.0 > files.page.y.0 + 150.);
    assert!((status.frame.size.height.0 - files.frame.size.height.0 * 0.38).abs() <= 2.);
    let grips = ui
        .labels
        .iter()
        .filter(|(_, label)| label.as_str() == "Resize tile")
        .filter_map(|(id, _)| {
            ui.core
                .measure(*id)
                .filter(|m| m.frame.size.width.0 > 0. && m.frame.size.height.0 > 0.)
                .map(|m| (*id, m))
        })
        .collect::<Vec<_>>();
    assert_eq!(grips.len(), 3);
    for (grip, before) in grips {
        assert!(before.frame.size.width.0 >= 8. && before.frame.size.height.0 >= 7.);
        assert!(ui.core.component_event(
            grip,
            EventKind::AccessibilityAction,
            &EventPayload::Map(vec![(
                "actionName",
                nsh_core::PayloadValue::Str("increment".into())
            )])
        ));
        ui.commit();
        let moved = ui.core.measure(grip).unwrap();
        assert!(moved.page.x.0 > before.page.x.0 || moved.page.y.0 > before.page.y.0);
        ui.press_with_clicks(grip, 2);
        let reset = ui.core.measure(grip).unwrap();
        assert_eq!(reset.page, before.page);
    }
    assert!(ui.has("old"));
    assert!(ui.has("new"));
    ui.press(ui.target("Toggle side-by-side diff"));
    assert!(ui.marker_opt("git-worktree-diff-native").is_some());
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    // The ignore-whitespace choice persists in pane state and asks for one new read.
    ui.press(ui.target("Ignore whitespace"));
    assert!(ui.pane_state().ignore_whitespace);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            &intents[0].action,
            GitAction::WorktreeDiff(request) if request.ignore_whitespace
        ));
    });
    // More than one request is never admitted for the same visible target.
    assert_eq!(ui.pane_state().view, GitPaneView::Worktree);
}

#[test]
fn git_header_switches_views_and_steps_down_with_pane_width() {
    let mut ui = Mounted::mount_header();
    assert!(ui.has("Commit log"));
    assert!(ui.has("Branch topology"));
    assert!(ui.has("main"));
    assert!(ui.has("repo-wt"));
    ui.press(ui.target("Branch topology"));
    assert_eq!(ui.header_pane_state().view, GitPaneView::Topology);
    assert_eq!(HEADER_ACTIVATIONS.with(|slot| *slot.borrow()), 1);
    let _ = ui.target("Workspace, 3 changes");
    ui.press(ui.target("Workspace, 3 changes"));
    assert_eq!(ui.header_pane_state().view, GitPaneView::Worktree);
    assert_eq!(HEADER_ACTIVATIONS.with(|slot| *slot.borrow()), 2);

    // Under 865 pt the worktree chip leaves first; the branch chip stays.
    ui.set_header_width(840.0);
    assert!(ui.has("main"));
    assert!(!ui.has("repo-wt"));
    // Under 665 pt the branch chip narrows; under 585 pt it hides.
    ui.set_header_width(560.0);
    assert!(!ui.has("main"));
    // Under 478 pt labels shorten and the count disappears.
    ui.set_header_width(450.0);
    assert!(ui.has("Log"));
    assert!(ui.has("Topology"));
    assert!(!ui.has("Commit log"));
    assert!(!ui.has("3"));
    // Under 290 pt a compact select keeps every view reachable.
    ui.set_header_width(250.0);
    assert!(ui.marker_opt("git-view-select").is_some());
}

#[test]
fn git_header_badge_distinguishes_detached_unborn_disconnected_and_plain() {
    let mut ui = Mounted::mount_header();
    let summary = HEADER_SUMMARY.with(|slot| slot.borrow().unwrap());
    let head = HEADER_HEAD.with(|slot| slot.borrow().unwrap());
    ui.update(move || {
        summary.set(Some(crate::reader::WorkspaceGitSummary {
            branch: None,
            worktree: "/repo".into(),
            linked_worktree: false,
        }));
    });
    assert!(ui.has("Detached HEAD"));
    ui.update(move || {
        summary.set(Some(crate::reader::WorkspaceGitSummary {
            branch: Some("main".into()),
            worktree: "/repo".into(),
            linked_worktree: false,
        }));
        head.set(Some(GitHead {
            branch: Some("main".into()),
            oid: None,
            ..Default::default()
        }));
    });
    assert!(ui.has("main · No commits yet"));
    ui.update(|| {
        let connected = HEADER_CONNECTED.with(|slot| slot.borrow().unwrap());
        connected.set(false);
    });
    assert!(ui.has("Disconnected"));
    ui.set_header_width(560.0);
    assert!(!ui.has("Disconnected"));
}

#[test]
fn tiled_graph_structured_filters_reach_the_query_and_clear_together() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(1280.0), Points(800.0)));
    ui.update(|| {
        let scope = MODEL.with(|slot| {
            let model = slot.borrow().unwrap();
            let scope = model.with_untracked(|m| m.scope.clone().unwrap());
            install_tile(scope.clone(), None);
            scope
        });
        let _ = scope;
    });
    ui.commit();
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let author = GitIdentity {
        name: "Ada".into(),
        email: "ada@example.invalid".into(),
    };
    let filter = GitGraphFilter {
        author: Some(author.clone()),
        path: Some(GitPath::new(b"src".to_vec()).unwrap()),
        path_directory: true,
        since: Some(100),
        until: Some(200),
        tag: Some("refs/tags/v1".into()),
        ..Default::default()
    };
    ui.update_pane(move |pane| pane.graph_filter = filter.clone());
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        let GitAction::Graph(query) = &intents[0].action else {
            panic!("expected graph query");
        };
        assert_eq!(query.filter.author, Some(author.clone()));
        assert_eq!(
            query.filter.path.as_ref().map(|p| p.as_bytes()),
            Some(b"src".as_slice())
        );
        assert!(query.filter.path_directory);
        assert_eq!(
            (query.filter.since, query.filter.until),
            (Some(100), Some(200))
        );
        assert_eq!(query.filter.tag.as_deref(), Some("refs/tags/v1"));
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    ui.press(ui.target("Clear filters"));
    let pane = ui.pane_state();
    assert_eq!(pane.graph_filter, GitGraphFilter::default());
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(&intents[0].action, GitAction::Graph(query) if query.filter == GitGraphFilter::default()));
    });
}

struct Mounted {
    core: Core<ApproxTextEngine>,
    labels: HashMap<NodeId, String>,
    texts: HashMap<NodeId, String>,
    test_ids: HashMap<String, NodeId>,
    accessibility: HashMap<NodeId, nsh_core::Accessibility>,
    scroll_content: HashMap<NodeId, nsh_core::Size<Points>>,
    vertical_scrolls: Vec<NodeId>,
    load_more_lists: Vec<NodeId>,
}
impl Mounted {
    fn new() -> Self {
        Self::mount(false)
    }
    fn mount_header() -> Self {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(800.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<HeaderFixture>(|| ()));
        let mut ui = Self {
            core,
            labels: HashMap::new(),
            texts: HashMap::new(),
            test_ids: HashMap::new(),
            accessibility: HashMap::new(),
            scroll_content: HashMap::new(),
            vertical_scrolls: Vec::new(),
            load_more_lists: Vec::new(),
        };
        ui.commit();
        ui
    }
    fn header_pane_state(&mut self) -> crate::pane::GitPaneState {
        let out = Rc::new(RefCell::new(None));
        let slot = out.clone();
        self.update(move || {
            *slot.borrow_mut() =
                Some(HEADER_PANE.with(|pane| pane.borrow().as_ref().unwrap().state()));
        });
        out.borrow_mut().take().expect("header pane state")
    }
    fn set_header_width(&mut self, width: f32) {
        self.update(move || {
            HEADER_WIDTH.with(|slot| slot.borrow().as_ref().unwrap().set(width));
        });
        self.commit();
    }
    fn mount(tiled: bool) -> Self {
        INTENTS.with(|slot| slot.borrow_mut().clear());
        REFUSE_NEXT.with(|slot| slot.borrow_mut().take());
        FEEDBACK.with(|slot| slot.borrow_mut().clear());
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(800.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        if tiled {
            core.mount_root(&Root::new::<TiledFixture>(|| ()));
        } else {
            core.mount_root(&Root::new::<Fixture>(|| ()));
        }
        let mut ui = Self {
            core,
            labels: HashMap::new(),
            texts: HashMap::new(),
            test_ids: HashMap::new(),
            accessibility: HashMap::new(),
            scroll_content: HashMap::new(),
            vertical_scrolls: Vec::new(),
            load_more_lists: Vec::new(),
        };
        ui.commit();
        ui
    }
    fn commit(&mut self) {
        // The split group positions its grip after measuring the two panels.
        for _ in 0..24 {
            let mut events = Vec::new();
            self.core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        self.core.component_layout(host, id, &listener, frame);
                    }
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        self.core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            self.core.run_component_tasks();
            self.commit_frame();
        }
    }
    fn commit_frame(&mut self) {
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        self.accessibility.insert(id, props.accessibility.clone());
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(id, label.to_string());
                        }
                        if let Some(test_id) = props.test_id {
                            self.test_ids.insert(test_id.to_string(), id);
                        }
                    }
                    MountItem::AccessibilityLabel { id, label } => {
                        if let Some(label) = label {
                            self.labels.insert(id, label.to_string());
                        } else {
                            self.labels.remove(&id);
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.clone());
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: false,
                        ..
                    } => {
                        if !self.vertical_scrolls.contains(&id) {
                            self.vertical_scrolls.push(id);
                        }
                    }
                    MountItem::ScrollContent { id, size } => {
                        self.scroll_content.insert(id, size);
                    }
                    MountItem::Events { id, events } => {
                        if events.contains(EventKind::LoadMore)
                            && !self.load_more_lists.contains(&id)
                        {
                            self.load_more_lists.push(id);
                        }
                    }
                    MountItem::Delete { id } => {
                        self.labels.remove(&id);
                        self.texts.remove(&id);
                        self.accessibility.remove(&id);
                        self.test_ids.retain(|_, node| *node != id);
                        self.scroll_content.remove(&id);
                        self.vertical_scrolls.retain(|scroll| *scroll != id);
                        self.load_more_lists.retain(|list| *list != id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn target(&self, label: &str) -> NodeId {
        let matches: Vec<NodeId> = self
            .labels
            .iter()
            .filter(|(_, value)| value.as_str() == label)
            .map(|(id, _)| *id)
            .collect();
        // A tooltip host repeats its control's label in NSH 0.10; prefer the
        // node that carries an accessibility role for pointer presses.
        matches
            .iter()
            .copied()
            .find(|id| {
                self.accessibility.get(id).is_some_and(|accessibility| {
                    !matches!(accessibility.role, nsh_core::AccessibilityRole::None)
                })
            })
            .or_else(|| matches.first().copied())
            .unwrap_or_else(|| panic!("missing label {label}"))
    }
    fn press(&mut self, id: NodeId) {
        let _ = self
            .core
            .component_event(id, EventKind::Press, &EventPayload::None);
        self.commit();
    }
    fn press_with_clicks(&mut self, id: NodeId, clicks: u32) {
        assert!(self.core.component_event(
            id,
            EventKind::Press,
            &EventPayload::Press(nsh_core::PressEvent {
                clicks,
                ..Default::default()
            })
        ));
        self.commit();
    }
    fn update(&mut self, f: impl FnOnce() + 'static) {
        STEP.with(|slot| *slot.borrow_mut() = Some(Box::new(f)));
        self.press(self.target("Fixture step"));
    }
    fn read<T: Clone + 'static>(&mut self, f: impl FnOnce(&Signal<GitView>) -> T + 'static) -> T {
        let out = Rc::new(RefCell::new(None));
        let slot = out.clone();
        self.update(move || {
            let model = MODEL.with(|slot| slot.borrow().unwrap());
            *slot.borrow_mut() = Some(f(&model));
        });
        out.borrow_mut().take().expect("fixture read")
    }
    fn pane_state(&mut self) -> crate::pane::GitPaneState {
        let out = Rc::new(RefCell::new(None));
        let slot = out.clone();
        self.update(move || {
            *slot.borrow_mut() = PANE.with(|pane| pane.borrow().as_ref().map(|pane| pane.state()));
        });
        out.borrow_mut().take().expect("fixture pane")
    }
    fn set_view(&mut self, view: GitPaneView) {
        self.update(move || {
            PANE.with(|slot| {
                if let Some(pane) = slot.borrow().as_ref() {
                    pane.update(|pane| pane.view = view);
                }
            });
        });
    }
    fn update_pane(&mut self, update: impl FnOnce(&mut crate::pane::GitPaneState) + 'static) {
        self.update(move || {
            PANE.with(|slot| {
                if let Some(pane) = slot.borrow().as_ref() {
                    pane.update(|pane| update(pane));
                }
            });
        });
    }
    fn has(&self, text: &str) -> bool {
        self.texts.values().any(|value| value.contains(text))
    }
    fn marker_opt(&self, marker: &str) -> Option<NodeId> {
        self.test_ids.get(marker).copied()
    }
    fn marker(&self, marker: &str) -> NodeId {
        *self
            .test_ids
            .get(marker)
            .unwrap_or_else(|| panic!("missing {marker}"))
    }

    fn text_bounds(&self, text: &str) -> nsh_core::Measurement {
        self.texts
            .iter()
            .filter(|(_, value)| value.contains(text))
            .filter_map(|(id, _)| self.core.measure(*id))
            .find(|bounds| bounds.frame.size.width.0 > 0.0 && bounds.frame.size.height.0 > 0.0)
            .unwrap_or_else(|| panic!("missing laid-out text {text}"))
    }
    fn exact_text_bounds(&self, text: &str) -> nsh_core::Measurement {
        self.texts
            .iter()
            .filter(|(_, value)| value.as_str() == text)
            .filter_map(|(id, _)| self.core.measure(*id))
            .find(|bounds| bounds.frame.size.width.0 > 0.0 && bounds.frame.size.height.0 > 0.0)
            .unwrap_or_else(|| panic!("missing exact laid-out text {text}"))
    }
    fn exact_text_bounds_below(&self, text: &str, min_y: f32) -> nsh_core::Measurement {
        self.texts
            .iter()
            .filter(|(_, value)| value.as_str() == text)
            .filter_map(|(id, _)| self.core.measure(*id))
            .filter(|bounds| {
                bounds.frame.size.width.0 > 0.0
                    && bounds.frame.size.height.0 > 0.0
                    && bounds.page.y.0 > min_y
            })
            .min_by(|a, b| a.page.y.0.total_cmp(&b.page.y.0))
            .unwrap_or_else(|| panic!("missing exact laid-out text {text} below {min_y}"))
    }
}
#[test]
fn groups_keep_index_and_disk_independent_and_conflicts_exclusive() {
    let model = model();
    let snapshot = &model.snapshot.unwrap().value.status;
    let unstaged = status::rows(&snapshot.paths, status::Group::Unstaged);
    assert_eq!(unstaged.len(), 2);
    assert_eq!(unstaged[0].path.as_bytes(), b"src/a.rs");
    assert_eq!(
        status::rows(&snapshot.paths, status::Group::Staged).len(),
        1
    );
    assert_eq!(
        status::rows(&snapshot.paths, status::Group::Conflicts).len(),
        1
    );
    assert_eq!(
        status::path_parts(&unstaged[0].path),
        ("src/".into(), "a.rs".into())
    );
}
#[test]
fn mounted_tabs_switch_auto_refresh_and_resize_commit_detail_split() {
    let mut ui = Mounted::new();
    // Changes tab starts active; the log tab is hidden until selected.
    assert!(ui.has("Unstaged (2)"));
    assert!(!ui.has("Latest 100"));
    assert!(!ui.has("Latest"));
    INTENTS.with(|slot| slot.borrow_mut().clear());

    let log_tab = ui.target("Log");
    let changes_tab = ui.target("Changes");
    let wide_changes = ui.core.measure(changes_tab).unwrap();
    let wide_log = ui.core.measure(log_tab).unwrap();
    let wide_span = wide_log.page.x.0 + wide_log.frame.size.width.0 - wide_changes.page.x.0;
    assert!(wide_span <= dimension::GIT_SIDEBAR_SELECTOR_WIDTH);
    ui.core
        .set_viewport(Size::new(Points(218.0), Points(700.0)));
    ui.commit();
    let changes = ui.core.measure(changes_tab).unwrap();
    let log = ui.core.measure(log_tab).unwrap();
    assert!(log.frame.size.width.0 < wide_log.frame.size.width.0);
    assert!((changes.frame.size.width.0 - log.frame.size.width.0).abs() <= 1.0);
    assert!(changes.frame.size.height.0 >= dimension::GIT_FIELD_HEIGHT);
    assert_eq!(changes.frame.size.height, log.frame.size.height);
    assert!(changes.page.x.0 + changes.frame.size.width.0 <= log.page.x.0);
    assert!(log.page.x.0 + log.frame.size.width.0 <= 218.0);
    ui.core
        .set_viewport(Size::new(Points(800.0), Points(700.0)));
    ui.commit();
    ui.press(log_tab);
    assert!(!ui.has("Latest 100"));
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            intents[0].action,
            GitAction::Log(GitLogPage::Latest(LOG_PAGE))
        ));
    });

    // Selecting a commit on the Log tab opens the resizable commit detail split.
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = m.snapshot.as_ref().unwrap();
                let target = GitCommitTarget {
                    service: snapshot.service.clone(),
                    workspace: snapshot.workspace.clone(),
                    repository: snapshot.repository.clone(),
                    commit: snapshot.value.log[0].clone(),
                    range_base: None,
                };
                m.target = Some(target);
                m.changes = Some(Arc::new(GitCommitChanges {
                    commit: snapshot.value.log[0].clone(),
                    base: None,
                    files: Vec::new(),
                    parent_commits: Vec::new(),
                    author_email: String::new(),
                    body: String::new(),
                    refs: Vec::new(),
                    lines: Vec::new(),
                }));
            })
        })
    });
    let grip = ui.target("Resize tile");
    let divider = ui.core.measure(grip).expect("divider geometry");
    assert!(divider.frame.size.height.0 > 0.0);
    let before_y = divider.page.y.0;
    assert!(ui.core.component_event(
        grip,
        EventKind::AccessibilityAction,
        &EventPayload::Map(vec![(
            "actionName",
            nsh_core::PayloadValue::Str("increment".into())
        )]),
    ));
    ui.commit();
    let after_y = ui.core.measure(grip).expect("divider geometry").page.y.0;
    assert!(after_y > before_y, "upper commit list must grow");
    ui.press_with_clicks(grip, 1);
    assert_eq!(ui.core.measure(grip).unwrap().page.y.0, after_y);
    ui.press_with_clicks(grip, 2);
    assert_eq!(ui.core.measure(grip).unwrap().page.y.0, before_y);

    // When scrolled into an older window, "Latest" jumps back and refreshes.
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.log_offset = 100;
            })
        })
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let latest = ui.target("Latest");
    ui.press(latest);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            intents[0].action,
            GitAction::Log(GitLogPage::Latest(LOG_PAGE))
        ));
    });

    // Switching back to Changes does not dispatch an extra Log refresh.
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let changes_tab = ui.target("Changes");
    ui.press(changes_tab);
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
}

#[test]
fn mounted_log_scroll_down_loads_older_commits_even_across_busy_refresh() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = Arc::make_mut(m.snapshot.as_mut().unwrap());
                snapshot.value.log = (0..100)
                    .map(|i| GitCommit {
                        oid: format!("{i:040x}"),
                        parents: Vec::new(),
                        author: "Ada".into(),
                        committed_at: 0,
                        subject: format!("commit {i}"),
                    })
                    .collect();
                m.log_has_older = true;
                m.loading = true;
            })
        })
    });
    // Switching to Log while loading=true defers Latest(100) refresh.
    let log_tab = ui.target("Log");
    ui.press(log_tab);
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));

    // Firing LoadMore while loading is busy queues the older-page request.
    let list_id = *ui.load_more_lists.last().expect("virtual list node");
    assert!(
        ui.core
            .component_event(list_id, EventKind::LoadMore, &EventPayload::None)
    );
    ui.commit();
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));

    // Settling the initial load flushes deferred Latest(100) first while keeping
    // the queued older-page load, which then fires as soon as Latest settles.
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.loading = false;
            })
        })
    });
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            intents[0].action,
            GitAction::Log(GitLogPage::Latest(LOG_PAGE))
        ));
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.loading = true;
            })
        })
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.loading = false;
            })
        })
    });
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            intents[0].action,
            GitAction::Log(GitLogPage::Older {
                skip: 100,
                count: LOG_PAGE
            })
        ));
    });

    // Advance snapshot to 200 commits and verify scrolling down near the bottom
    // via ScrollEvent triggers the next page (skip = 200).
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = Arc::make_mut(m.snapshot.as_mut().unwrap());
                snapshot.value.log = (0..200)
                    .map(|i| GitCommit {
                        oid: format!("{i:040x}"),
                        parents: Vec::new(),
                        author: "Ada".into(),
                        committed_at: 0,
                        subject: format!("commit {i}"),
                    })
                    .collect();
                m.log_has_older = true;
                m.loading = false;
            })
        })
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let scroll_payload = EventPayload::Map(vec![
        (
            "offset",
            nsh_core::PayloadValue::Point(nsh_core::Point::new(Points(0.0), Points(8000.0))),
        ),
        (
            "contentSize",
            nsh_core::PayloadValue::Size(Size::new(Points(300.0), Points(8800.0))),
        ),
        (
            "size",
            nsh_core::PayloadValue::Size(Size::new(Points(300.0), Points(600.0))),
        ),
        ("zoomScale", nsh_core::PayloadValue::Number(1.0)),
    ]);
    assert!(
        ui.core
            .component_event(list_id, EventKind::Scroll, &scroll_payload)
    );
    ui.commit();
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            intents[0].action,
            GitAction::Log(GitLogPage::Older {
                skip: 200,
                count: LOG_PAGE
            })
        ));
    });
}

#[test]
fn mounted_history_keeps_both_lines_and_head_inside_a_narrow_row() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = Arc::make_mut(m.snapshot.as_mut().unwrap());
                snapshot.value.log[0].subject =
                    "history subject with a very long suffix ".repeat(6);
            });
        })
    });
    let log_tab = ui.target("Log");
    ui.press(log_tab);
    ui.core
        .set_viewport(Size::new(Points(305.0), Points(700.0)));
    ui.commit();
    let id = ui
        .labels
        .iter()
        .find(|(_, label)| label.contains("abcdef1234567890 · history subject"))
        .expect("full title remains accessible")
        .0;
    let row = ui.core.measure(*id).expect("history button layout");
    let subject = ui.text_bounds("history subject");
    let badge = ui.text_bounds("HEAD");
    let metadata = ui.text_bounds("Ada Lovelace");
    for content in [subject, badge, metadata] {
        assert!(content.page.x.0 > row.page.x.0 + RAIL_DOT);
        assert!(
            content.page.x.0 + content.frame.size.width.0
                <= row.page.x.0 + row.frame.size.width.0 + 1.0
        );
        assert!(content.page.y.0 >= row.page.y.0);
        assert!(
            content.page.y.0 + content.frame.size.height.0
                <= row.page.y.0 + row.frame.size.height.0 + 1.0
        );
    }
    assert!(badge.page.x.0 >= subject.page.x.0 + subject.frame.size.width.0 - 1.0);
    assert!(metadata.page.y.0 > subject.page.y.0);
}

#[test]
fn mounted_status_tree_depth_tracks_parent_compression_after_refresh() {
    let mut ui = Mounted::new();
    let set_paths = |paths: Vec<GitPathStatus>| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let head = m
                    .overview
                    .as_ref()
                    .and_then(|overview| overview.status())
                    .map(|status| status.head.clone())
                    .expect("fixture status head");
                let status = GitStatus { head, paths };
                if let Some(overview) = m.overview.as_ref()
                    && let octarium_api::observe::resources::GitOverview::Repository {
                        repository,
                        ..
                    } = overview.as_ref()
                {
                    let repository = repository.clone();
                    m.overview = Some(Arc::new(
                        octarium_api::observe::resources::GitOverview::Repository {
                            repository,
                            status: status.clone(),
                        },
                    ));
                }
                if let Some(snapshot) = m.snapshot.as_mut() {
                    Arc::make_mut(snapshot).value.status = status;
                }
            })
        })
    };
    ui.update({
        move || {
            set_paths(vec![path(
                "src/view/git.rs",
                GitChange::Unchanged,
                GitChange::Untracked,
            )])
        }
    });
    let compressed = ui.text_bounds("git.rs").page.x.0;

    ui.update({
        move || {
            set_paths(vec![
                path(
                    "src/view/git.rs",
                    GitChange::Unchanged,
                    GitChange::Untracked,
                ),
                path("src/lib.rs", GitChange::Unchanged, GitChange::Untracked),
            ])
        }
    });
    let split = ui.text_bounds("git.rs").page.x.0;
    assert!(
        ((split - compressed) - dimension::GIT_TREE_DEPTH).abs() <= 1.0,
        "expected one more guide after parent chain split, got {compressed} -> {split}"
    );
}

#[test]
fn mounted_group_title_sits_next_to_its_disclosure_icon() {
    let ui = Mounted::new();
    let group = ui
        .core
        .measure(ui.target("Unstaged (2)"))
        .expect("group layout");
    let title = ui.text_bounds("Unstaged (2)");
    assert!(title.page.x.0 >= group.page.x.0 + dimension::COMPACT_ICON);
    let center = |measurement: nsh_core::Measurement| {
        measurement.page.y.0 + measurement.frame.size.height.0 / 2.0
    };
    assert!((center(group) - center(title)).abs() <= 1.0);
}

#[test]
fn history_of_git_status_renders_before_a_fresh_overview() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.cached_overview = m.overview.take();
                m.presence = GitPresence::Unknown;
                m.overview_pending = true;
            })
        })
    });
    // Cached repository overview keeps header chrome and Changes/Log tabs intact
    // while waiting for the fresh baseline, instead of flashing non-repository chrome.
    assert!(ui.has("main"));
    assert!(ui.has("abcdef12 · Local only"));
    assert!(ui.has("Changes"));
    assert!(ui.has("Unstaged (2)"));
    assert!(ui.has("a.rs"));
    let refresh = ui.target("Refresh");
    ui.press(refresh);
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.cached_overview = None;
                m.presence = GitPresence::Absent;
                m.overview_pending = false;
            })
        })
    });
    assert!(!ui.has("main"));
    assert!(!ui.has("Changes"));
    assert!(!ui.has("a.rs"));
    assert!(!ui.has("Unstaged (2)"));
}

#[test]
fn overview_loading_only_appears_before_the_first_status() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.overview_pending = true;
            })
        })
    });
    assert!(!ui.has("Reading Git status"));
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.overview = None;
            })
        })
    });
    assert!(ui.has("Reading Git status"));
    assert!(!ui.has("No Git changes"));
}

#[test]
fn mounted_groups_refresh_pins_states_and_locale_are_reactive() {
    let mut ui = Mounted::new();
    // The branch is the title bar's job now; the pane draws the tree it owns.
    for text in [
        "Local only",
        "Conflicts (1)",
        "Unstaged (2)",
        "Staged (1)",
        "src",
        "a.rs",
    ] {
        assert!(ui.has(text), "{text}");
    }
    for label in ["Stage file", "Unstage file", "Commit…"] {
        assert!(!ui.labels.values().any(|s| s == label));
    }
    let refresh = ui.target("Refresh");
    ui.press(refresh);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].generation, 7);
        assert!(matches!(intents[0].action, GitAction::Observe));
    });
    ui.update(|| BLOCKED.with(|slot| slot.borrow().unwrap().set(true)));
    ui.press(refresh);
    INTENTS.with(|slot| assert_eq!(slot.borrow().len(), 1));
    ui.update(|| {
        BLOCKED.with(|slot| slot.borrow().unwrap().set(false));
        MODEL.with(|slot| slot.borrow().unwrap().update(|m| m.loading = true));
    });
    assert!(!ui.has("Reading Git status"));
    ui.press(refresh);
    INTENTS.with(|slot| assert_eq!(slot.borrow().len(), 1));
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.loading = false;
                m.error = Some("refresh failed".into());
            })
        })
    });
    assert!(!ui.has("Status is out of date"));
    FEEDBACK.with(|slot| {
        assert!(
            slot.borrow()
                .contains(&octarium_i18n::message::UiText::verbatim("refresh failed"))
        )
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.error = None;
                if let Some(overview) = m.overview.as_mut()
                    && let octarium_api::observe::resources::GitOverview::Repository {
                        status, ..
                    } = Arc::make_mut(overview)
                {
                    status.paths.clear();
                }
            })
        })
    });
    assert!(ui.has("No Git changes in this folder"));
    assert!(!ui.has("Staged (1)"));
    ui.update(|| {
        COPY.with(|slot| {
            slot.borrow()
                .unwrap()
                .update(|i18n| i18n.borrow_mut().set_locale(SupportedLocale::ZhCn))
        })
    });
    assert!(!ui.has("Local only"));
}

#[test]
fn mounted_status_group_virtualizes_past_200_paths_without_limit_notice() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let paths = (0..220)
                    .map(|i| {
                        path(
                            &format!("dir/file_{i:03}.rs"),
                            GitChange::Unchanged,
                            GitChange::Modified,
                        )
                    })
                    .collect();
                if let Some(overview) = m.overview.as_mut()
                    && let octarium_api::observe::resources::GitOverview::Repository {
                        status, ..
                    } = Arc::make_mut(overview)
                {
                    status.paths = paths;
                }
            })
        })
    });
    assert!(ui.has("Unstaged (220)"));
    assert!(!ui.has("First 200 paths"));
}

#[test]
fn absent_root_offers_creation_and_dispatches_an_init_intent() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.snapshot = None;
                m.overview = None;
                m.presence = GitPresence::Absent;
                m.setup = crate::setup::GitSetup::default();
            })
        })
    });
    // The pane explains the state; the window keeps its history and log rows out.
    assert!(ui.has("This folder is not a Git repository"));
    assert!(!ui.has("Commit history"));
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let create = ui.target("Create repository");
    ui.press(create);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        let intent = intents.last().expect("create dispatches one intent");
        match &intent.action {
            GitAction::Init(request) => {
                assert_eq!(request.initial_branch, "main");
                assert_eq!(request.identity, None);
            }
            _ => panic!("expected an init intent"),
        }
    });
}

#[test]
fn onboarding_offers_a_linked_worktree_only_until_one_exists() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.presence = GitPresence::Repository;
                m.setup.initialized = true;
                m.setup.worktree_path = "/tmp/repo-wt".into();
                m.setup.worktree_branch = "repo-wt".into();
            })
        })
    });
    assert!(ui.has("Create a linked worktree"));
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let create = ui.target("Create worktree");
    ui.press(create);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        let intent = intents
            .last()
            .expect("worktree creation dispatches one intent");
        match &intent.action {
            GitAction::Mutate(GitMutation::AddWorktree { path, checkout }) => {
                // The pane derives a sibling destination from the resolved root.
                assert!(path.is_absolute());
                assert!(
                    path.to_string_lossy().ends_with("-wt"),
                    "{path:?} must be a sibling default"
                );
                assert!(matches!(checkout, GitWorktreeCheckout::NewBranch { .. }));
            }
            _ => panic!("expected an add-worktree intent"),
        }
    });
    // Once a linked worktree is listed, the optional card is gone for good.
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = Arc::make_mut(m.snapshot.as_mut().unwrap());
                snapshot.value.worktrees.push(GitWorktree {
                    path: "/tmp/repo-wt".into(),
                    head: None,
                    branch: Some("repo-wt".into()),
                    main: false,
                    bare: false,
                    detached: false,
                    locked: None,
                    prunable: None,
                    exists: true,
                });
            })
        })
    });
    assert!(!ui.has("Create a linked worktree"));
}

#[test]
fn unborn_repository_offers_the_first_commit_and_stages_what_it_shows() {
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                m.presence = GitPresence::Repository;
                m.probe = None;
                let overview = Arc::make_mut(m.overview.as_mut().unwrap());
                if let octarium_api::observe::resources::GitOverview::Repository {
                    status, ..
                } = overview
                {
                    status.head.oid = None;
                }
                if let Some(snapshot) = m.snapshot.as_mut() {
                    Arc::make_mut(snapshot).value.status.head.oid = None;
                }
            })
        })
    });
    assert!(ui.has("First commit"));
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let commit = ui.target("Commit");
    ui.press(commit);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        let intent = intents.last().expect("commit dispatches one intent");
        match &intent.action {
            GitAction::FirstCommit { paths, message } => {
                assert!(!paths.is_empty(), "the card commits what it lists");
                assert_eq!(message, "Initial commit");
            }
            _ => panic!("expected a first-commit intent"),
        }
    });
}

#[test]
fn tiled_log_auto_selects_first_commit_and_remembers_selection_across_views() {
    let mut ui = Mounted::mount(true);
    ui.core
        .set_viewport(Size::new(Points(1280.0), Points(800.0)));
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    let query = INTENTS.with(|slot| {
        let mut intents = slot.borrow_mut();
        assert_eq!(intents.len(), 1);
        let GitAction::Graph(query) = intents.pop().unwrap().action else {
            panic!("expected graph query")
        };
        query
    });
    let head_oid = ui.read(|model| {
        model.with_untracked(|m| m.snapshot.as_ref().unwrap().value.log[0].oid.clone())
    });
    ui.update({
        let head_oid = head_oid.clone();
        move || {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    let page = m.snapshot.as_ref().unwrap();
                    let commit = page.value.log[0].clone();
                    m.graph_filter = Some(query.filter.clone());
                    m.graph = Some(Arc::new(GitObservation {
                        workspace: page.workspace.clone(),
                        service: page.service.clone(),
                        repository: page.repository.clone(),
                        revision: 2,
                        observed_at: page.observed_at,
                        value: GitGraphPage {
                            branches: vec![],
                            commits: vec![commit],
                            next: None,
                            topology: None,
                            tags: Vec::new(),
                            authors: Vec::new(),
                        },
                    }));
                    let _ = &head_oid;
                })
            })
        }
    });
    // The newest available commit is selected and its changes are requested.
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(
            &intents[0].action,
            GitAction::Changes(target) if target.commit.oid == head_oid
        ));
    });
    let pane = ui.pane_state();
    assert_eq!(pane.view, GitPaneView::Graph);
    assert_eq!(
        pane.selected.as_ref().map(|t| t.commit.oid.as_str()),
        Some(head_oid.as_str())
    );

    // Switching the view keeps the selected commit and the filter state.
    ui.set_view(GitPaneView::Worktree);
    assert_eq!(ui.pane_state().view, GitPaneView::Worktree);
    assert_eq!(
        ui.pane_state()
            .selected
            .as_ref()
            .map(|t| t.commit.oid.as_str()),
        Some(head_oid.as_str())
    );
    ui.set_view(GitPaneView::Topology);
    assert_eq!(ui.pane_state().view, GitPaneView::Topology);
    assert_eq!(
        ui.pane_state()
            .selected
            .as_ref()
            .map(|t| t.commit.oid.as_str()),
        Some(head_oid.as_str())
    );
}

#[test]
fn tiled_topology_baseline_shows_children_and_linear_history() {
    let mut ui = Mounted::mount(true);
    ui.update(|| {
        let model = MODEL.with(|slot| slot.borrow().unwrap());
        let scope = model.with_untracked(|m| m.scope.clone().unwrap());
        install_tile(scope, None);
    });
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let snapshot = m.snapshot.as_ref().unwrap();
                let older = snapshot.value.log[0].clone();
                let tip = GitCommit {
                    oid: "c".repeat(40),
                    parents: vec![older.oid.clone()],
                    author: "Ada".into(),
                    committed_at: 0,
                    subject: "baseline tip".into(),
                };
                let main_tip = GitCommit {
                    oid: "d".repeat(40),
                    parents: vec![tip.oid.clone()],
                    author: "Ada".into(),
                    committed_at: 0,
                    subject: "main work".into(),
                };
                let baseline_branch = GitBranch {
                    reference: "refs/remotes/origin/main".into(),
                    oid: tip.oid.clone(),
                    current: false,
                    upstream: None,
                    symbolic_target: None,
                    remote: true,
                };
                let main_branch = GitBranch {
                    reference: "refs/heads/main".into(),
                    oid: main_tip.oid.clone(),
                    current: true,
                    upstream: Some("refs/remotes/origin/main".into()),
                    symbolic_target: None,
                    remote: false,
                };
                m.topology = Some(Arc::new(GitObservation {
                    workspace: snapshot.workspace.clone(),
                    service: snapshot.service.clone(),
                    repository: snapshot.repository.clone(),
                    revision: 3,
                    observed_at: snapshot.observed_at,
                    value: GitBranchTopology {
                        baseline: Some(baseline_branch.reference.clone()),
                        nodes: vec![
                            GitBranchNode {
                                branch: baseline_branch,
                                tip: tip.clone(),
                                parent: None,
                                base: None,
                                ahead: Some(0),
                                behind: Some(0),
                                commits: vec![tip.clone(), older.clone()],
                            },
                            GitBranchNode {
                                branch: main_branch,
                                tip: main_tip,
                                parent: Some("refs/remotes/origin/main".into()),
                                base: Some(tip),
                                ahead: Some(1),
                                behind: Some(0),
                                commits: vec![],
                            },
                        ],
                        worktrees: Vec::new(),
                        limited: false,
                    },
                }));
            })
        })
    });
    ui.set_view(GitPaneView::Topology);
    assert!(!ui.has("Search commits or hash"));
    // Baseline detail lists its derived children instead of a one-node path.
    assert!(ui.has("Derived branches"));
    // Baseline timeline shows the tracked first-parent history, not only the tip.
    assert!(ui.has("baseline tip"));
    assert!(ui.has("history subject"));

    // The derived branch path starts on the content spine, not centred in a
    // full-width button.
    ui.press(ui.target("main"));
    let heading = ui.text_bounds("Ancestry path");
    let chip = ui.text_bounds("origin/main");
    assert!(
        chip.page.x.0 < heading.page.x.0 + 80.0,
        "path chip must align with the section: heading {:?}, chip {:?}",
        heading.page,
        chip.page
    );

    ui.core.set_viewport(Size::new(Points(1440.), Points(900.)));
    ui.commit();
    let map = ui.core.measure(ui.marker("git-branch-map")).unwrap();
    let timeline = ui
        .core
        .measure(ui.marker("git-topology-detail-scroll"))
        .unwrap();
    assert!(map.frame.size.width.0 > 500.);
    assert!(timeline.page.y.0 > map.page.y.0);
    assert!(timeline.frame.size.height.0 > 300.);
    ui.update_pane(|pane| {
        pane.topology_branch = None;
        pane.selected = None;
    });
    assert_eq!(
        ui.pane_state()
            .selected
            .expect("wide topology selection")
            .commit
            .oid,
        "d".repeat(40)
    );
}

#[test]
fn tiled_topology_timeline_loads_older_pages_on_scroll() {
    let mut ui = Mounted::mount(true);
    let (workspace, service, repository, older) = ui.read(|model| {
        model.with_untracked(|m| {
            let snapshot = m.snapshot.as_ref().unwrap();
            (
                snapshot.workspace.clone(),
                snapshot.service.clone(),
                snapshot.repository.clone(),
                snapshot.value.log[0].clone(),
            )
        })
    });
    let tip = GitCommit {
        oid: "e".repeat(40),
        parents: vec![older.oid.clone()],
        author: "Ada".into(),
        committed_at: 0,
        subject: "timeline tip".into(),
    };
    let baseline_ref = "refs/heads/main".to_string();
    let branch = GitBranch {
        reference: baseline_ref.clone(),
        oid: tip.oid.clone(),
        current: true,
        upstream: None,
        symbolic_target: None,
        remote: false,
    };
    ui.update({
        let workspace = workspace.clone();
        let service = service.clone();
        let repository = repository.clone();
        let tip = tip.clone();
        let older = older.clone();
        let branch = branch.clone();
        move || {
            let model = MODEL.with(|slot| slot.borrow().unwrap());
            let scope = model.with_untracked(|m| m.scope.clone().unwrap());
            install_tile(scope, None);
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    m.topology = Some(Arc::new(GitObservation {
                        workspace: workspace.clone(),
                        service: service.clone(),
                        repository: repository.clone(),
                        revision: 3,
                        observed_at: SystemTime::UNIX_EPOCH,
                        value: GitBranchTopology {
                            baseline: Some(branch.reference.clone()),
                            nodes: vec![GitBranchNode {
                                branch: branch.clone(),
                                tip: tip.clone(),
                                parent: None,
                                base: None,
                                ahead: Some(0),
                                behind: Some(0),
                                commits: vec![tip.clone(), older.clone()],
                            }],
                            worktrees: Vec::new(),
                            limited: false,
                        },
                    }));
                })
            })
        }
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    ui.set_view(GitPaneView::Topology);
    let first_query = INTENTS.with(|slot| {
        slot.borrow()
            .iter()
            .rev()
            .find_map(|intent| match &intent.action {
                GitAction::Timeline(query) => Some(query.clone()),
                _ => None,
            })
            .expect("timeline first page requested")
    });
    assert_eq!(first_query.limit, 50);
    assert_eq!(
        first_query.filter.branch.as_deref(),
        Some(baseline_ref.as_str())
    );
    assert!(first_query.filter.first_parent);
    assert!(first_query.cursor.is_none());

    let cursor = GitGraphCursor {
        filter: first_query.filter.clone(),
        tips: vec![tip.oid.clone()],
        offset: 2,
    };
    let page = GitObservation {
        workspace: workspace.clone(),
        service: service.clone(),
        repository: repository.clone(),
        revision: 4,
        observed_at: SystemTime::UNIX_EPOCH,
        value: GitGraphPage {
            branches: Vec::new(),
            commits: vec![tip.clone(), older.clone()],
            next: Some(cursor.clone()),
            topology: None,
            tags: Vec::new(),
            authors: Vec::new(),
        },
    };
    ui.update({
        let baseline_ref = baseline_ref.clone();
        move || {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    m.generation += 1;
                    m.timeline_branch = Some(baseline_ref.clone());
                    m.timeline = Some(Arc::new(page.clone()));
                    m.timeline_error = None;
                })
            })
        }
    });
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let timeline_list = *ui.load_more_lists.last().expect("timeline list");
    let _ = ui
        .core
        .component_event(timeline_list, EventKind::LoadMore, &EventPayload::None);
    ui.commit();
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1, "one older page is requested per approach");
        assert!(matches!(
            &intents[0].action,
            GitAction::Timeline(query)
                if query.cursor.as_ref() == Some(&cursor)
                    && query.filter == cursor.filter
        ));
    });

    // Accept the older page and finish the history: another approach does not
    // request anything more.
    let oldest = GitCommit {
        oid: "f".repeat(40),
        parents: Vec::new(),
        author: "Ada".into(),
        committed_at: 0,
        subject: "oldest ancestor".into(),
    };
    ui.update({
        let oldest = oldest.clone();
        move || {
            MODEL.with(|slot| {
                slot.borrow().unwrap().update(|m| {
                    m.generation += 1;
                    let previous = m.timeline.as_ref().unwrap().clone();
                    let mut value = previous.value.clone();
                    value.commits.push(oldest.clone());
                    value.next = None;
                    m.timeline = Some(Arc::new(GitObservation {
                        workspace: previous.workspace.clone(),
                        service: previous.service.clone(),
                        repository: previous.repository.clone(),
                        revision: previous.revision + 1,
                        observed_at: previous.observed_at,
                        value,
                    }));
                })
            })
        }
    });
    assert!(ui.has("oldest ancestor"));
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let _ = ui
        .core
        .component_event(timeline_list, EventKind::LoadMore, &EventPayload::None);
    ui.commit();
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn changes_tree_unifies_depth_with_files_and_toggles_directory_disclosure() {
    assert_eq!(dimension::GIT_TREE_DEPTH, dimension::FILE_TREE_DEPTH);
    let mut ui = Mounted::new();
    ui.update(|| {
        MODEL.with(|slot| {
            slot.borrow().unwrap().update(|m| {
                let head = m
                    .overview
                    .as_ref()
                    .and_then(|o| o.status())
                    .map(|s| s.head.clone())
                    .expect("fixture head");
                let mut modified = path("src/a.rs", GitChange::Unchanged, GitChange::Modified);
                modified.worktree_lines = Some(GitLineStats {
                    added: 3,
                    removed: 1,
                });
                let added = path("src/b.rs", GitChange::Unchanged, GitChange::Added);
                let status = GitStatus {
                    head,
                    paths: vec![modified, added],
                };
                if let Some(overview) = m.overview.as_ref()
                    && let octarium_api::observe::resources::GitOverview::Repository {
                        repository,
                        ..
                    } = overview.as_ref()
                {
                    m.overview = Some(Arc::new(
                        octarium_api::observe::resources::GitOverview::Repository {
                            repository: repository.clone(),
                            status: status.clone(),
                        },
                    ));
                }
                if let Some(snapshot) = m.snapshot.as_mut() {
                    Arc::make_mut(snapshot).value.status = status;
                }
            });
        });
    });
    assert!(ui.has("a.rs"));
    assert!(ui.has("b.rs"));
    assert!(ui.has("+3"));
    assert!(ui.has("−1"));
    let dir_id = ui
        .accessibility
        .iter()
        .find(|(_, acc)| acc.state.expanded == Some(true))
        .map(|(&id, _)| id)
        .expect("expanded src directory");
    ui.press(dir_id);
    assert!(!ui.has("a.rs"));
    ui.press(dir_id);
    assert!(ui.has("a.rs"));
}
