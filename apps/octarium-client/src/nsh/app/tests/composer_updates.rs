//! Drive the real retained composer and inspector, observing actual mount work.
use crate::nsh::window::feature_states;
use std::collections::HashSet;

use nsh_core::{EventKind, EventPayload, NodeId};
use octarium_ui_sessions::composer::{
    port::SessionPort,
    protocol::{EditorEvent, EditorSnapshot, EventKind as EditorKind, Selection},
};

use super::*;
use crate::nsh::window::tests::session_hosts::{Mailbox, fixture_session, publish_fixture_model};
use octarium_ui_sessions::window::SessionComposerHost as SessionHost;

thread_local! {
    static STATE: RefCell<Option<(ViewState, SessionHost)>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static MAILBOX: RefCell<Option<Rc<Mailbox>>> = const { RefCell::new(None) };
}

#[component]
fn ComposerWorkspace() -> impl IntoElement {
    render_composer_workspace(false)
}

#[component]
fn ComposerWorkspaceWithSidebar() -> impl IntoElement {
    render_composer_workspace(true)
}

fn render_composer_workspace(with_sidebar: bool) -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let mailbox = Rc::new(Mailbox::default());
    MAILBOX.with(|slot| *slot.borrow_mut() = Some(mailbox.clone()));
    feature_states()
        .sessions()
        .set_port(Some(mailbox as Rc<dyn SessionPort>));
    provide_context(crate::nsh::ui::notifications::Notifications::new());
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    state.attach_copy(copy.read_only());
    let host = fixture_session(&state, octarium_ui_window::dock::tiling::LeafId(0));
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            let row = &mut store.rows[0];
            row.composer.sendable = true;
            row.composer.send_context_ready = true;
            row.composer.removable = true;
            row.composer.text = "draft".into();
        });
    }
    state
        .model
        .update(|m| m.status = crate::nsh::window::model::Status::Observing);
    let workspace = state
        .model
        .with_untracked(|m| m.selected.clone())
        .expect("a selected workspace");
    let mut tree = octarium_ui_files::FilesTreeModel::new(workspace.workspace.clone(), "root", []);
    let load = tree.begin_root_load().unwrap();
    tree.apply_loaded(
        &load,
        vec![octarium_ui_files::WorkspaceNode {
            name: "src".into(),
            relative_path: "src".into(),
            is_directory: true,
            is_symlink: false,
            size: None,
            modified: None,
        }],
    )
    .unwrap();
    let scope = octarium_ui_files::browser::FilesScope {
        workspace,
        request: state.model.with_untracked(|m| m.request),
        incarnation: 1,
    };
    feature_states().files().set_publication_for_test(
        octarium_ui_files::runtime::FilesPublication {
            view: octarium_ui_files::browser::FilesView {
                scope: Some(scope),
                tree: tree.projection(),
                ..Default::default()
            },
            editor_error: None,
        },
    );
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    STATE.with(|s| *s.borrow_mut() = Some((state.clone(), host)));
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .optional_label(Some("Composer test action".into()))
                .on_press(|| ACTION.with(|a| a.borrow_mut().take().unwrap())()),
        )
        .child(with_sidebar.then(|| {
            crate::nsh::ui::shell::sidebar::navigation(
                state.clone(),
                layout.clone(),
                signal(false),
                copy.read_only(),
            )
        }))
        .child(
            workspace_area(&layout, computed(|| true)).child(
                octarium_ui_window::dock::frame(layout.compact)
                    .child(workspace_tiles(
                        state.clone(),
                        layout.clone(),
                        computed(|| Some("monospace".into())),
                        (computed(|| true), None),
                        (
                            computed(|| "monospace".into()),
                            computed(octarium_ui_terminal::view::TerminalFont::default),
                        ),
                        copy.read_only(),
                        None,
                    ))
                    .child(
                        workspace_inspector(state.clone(), layout.clone(), copy.read_only())
                            .optional_label(Some("Composer test inspector".into())),
                    ),
            ),
        )
}

fn run<T: 'static>(app: &mut MenuHarness, f: impl FnOnce() -> T + 'static) -> T {
    let result = Rc::new(RefCell::new(None));
    let out = result.clone();
    ACTION.with(|a| *a.borrow_mut() = Some(Box::new(move || *out.borrow_mut() = Some(f()))));
    assert!(app.core.component_event(
        app.labels["Composer test action"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    result.borrow_mut().take().unwrap()
}
fn emit(app: &mut MenuHarness, kind: EditorKind, text: &str, marked: bool, head: usize) {
    let (id, proposal) = app
        .components
        .iter()
        .find(|(_, name)| name.as_str() == crate::nsh::native::composer::NAME)
        .map(|(id, _)| {
            (
                *id,
                serde_json::from_value::<octarium_ui_sessions::composer::binding::Proposal>(
                    app.component_props[id]["proposal"].clone(),
                )
                .unwrap(),
            )
        })
        .unwrap();
    let event = EditorEvent {
        kind,
        request_id: Some(proposal.request.request_id),
        source: Some(proposal.source),
        authority_request: Some(proposal.authority_request),
        current: EditorSnapshot {
            text: text.into(),
            selection: Selection { anchor: head, head },
            editable: proposal.request.editable,
        },
        marked,
    };
    assert!(app.core.component_event(
        id,
        EventKind::NativeEvent,
        &EventPayload::Native {
            name: "editor".into(),
            data: serde_json::to_value(event).unwrap()
        }
    ));
    app.settle();
}
fn ancestors(app: &MenuHarness, node: NodeId) -> HashSet<NodeId> {
    let mut nodes = HashSet::new();
    let mut current = node;
    while let Some(parent) = app.parents.get(&current) {
        assert!(nodes.insert(*parent), "mounted hierarchy must not cycle");
        current = *parent;
    }
    nodes
}

fn descendants(app: &MenuHarness, root: NodeId) -> HashSet<NodeId> {
    let mut nodes = HashSet::from([root]);
    loop {
        let before = nodes.len();
        for (child, parent) in &app.parents {
            if nodes.contains(parent) {
                nodes.insert(*child);
            }
        }
        if nodes.len() == before {
            return nodes;
        }
    }
}

#[test]
fn dock_drop_preview_paints_above_retained_reading() {
    let app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1600., 1000.);
    let preview = app.test_ids["dock-drop-preview-layer"];
    let dock = app.test_ids["workspace-dock-tiles"];
    let dock_branch = |node| {
        std::iter::successors(Some(node), |node| app.parents.get(node).copied())
            .find(|node| app.parents.get(node) == Some(&dock))
    };
    let preview_branch = dock_branch(preview).expect("expected preview in the Dock");
    let reading_branches: Vec<_> = app
        .vertical_scrolls
        .iter()
        .copied()
        .filter_map(dock_branch)
        .collect();
    assert!(
        !reading_branches.is_empty(),
        "expected retained reading in the Dock"
    );
    let siblings = &app.paint_order[&dock];
    let paint_index = |node| {
        siblings
            .iter()
            .position(|&sibling| sibling == node)
            .unwrap()
    };
    for branch in reading_branches {
        assert!(
            paint_index(preview_branch) > paint_index(branch),
            "Dock preview must paint after the retained reading"
        );
    }
}

#[test]
fn send_replaces_native_composer_without_replacing_the_reading_scroll() {
    let mut app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1600., 1000.);
    let reading_scrolls = app.vertical_scrolls.clone();
    assert!(
        !reading_scrolls.is_empty(),
        "the production reading must be mounted"
    );
    let composers = |app: &MenuHarness| {
        app.components
            .iter()
            .filter(|(_, name)| name.as_str() == crate::nsh::native::composer::NAME)
            .map(|(id, _)| *id)
            .collect::<HashSet<_>>()
    };
    let mut previous = composers(&app);
    assert!(!previous.is_empty());
    for incarnation in [2, 3] {
        run(&mut app, move || {
            STATE.with(|slot| {
                let borrowed = slot.borrow();
                let state = &borrowed.as_ref().unwrap().0;
                let next = state.model.get_untracked();
                if let Some(signal) = feature_states().sessions_store() {
                    signal.update(|store| {
                        store.rows[0].incarnation = Some(incarnation);
                        store.rows[0].composer.binding = incarnation;
                        store.rows[0].composer.restoration = incarnation;
                    });
                }
                batch(|| {
                    crate::nsh::window::tests::session_hosts::publish_fixture_model(state, next)
                });
                assert_eq!(
                    state.selected_host().unwrap().id.incarnation,
                    Some(incarnation)
                );
            })
        });
        assert!(
            reading_scrolls.is_subset(&app.vertical_scrolls),
            "SEND deleted an already mounted scroll; newly keyed composers may add their own scrolls"
        );
        let current = composers(&app);
        assert!(
            current.difference(&previous).next().is_some(),
            "native custody must still be incarnation keyed"
        );
        previous = current;
    }
}

#[test]
fn sending_from_history_scrolls_to_the_latest_message() {
    use octarium_ui_message::rows;

    let mut app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1180., 660.);
    run(&mut app, || {
        STATE.with(|slot| {
            let borrowed = slot.borrow();
            let state = &borrowed.as_ref().unwrap().0;
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    let row = &mut store.rows[0];
                    row.transcript =
                        std::sync::Arc::new(crate::nsh::ui::conversation::projected_with_roles(
                            rows::next_namespace(),
                            std::iter::repeat_n(
                                octarium_domain::session::message::MessageRole::User,
                                36,
                            ),
                        ));
                    row.composer.mode = Some(octarium_api::commands::PromptMode::Prompt);
                    row.composer.durable_revision = Some(1);
                });
            }
            publish_fixture_model(state, next);
        });
    });
    emit(&mut app, EditorKind::Adopted, "draft", false, 5);
    let (scroll, end) = app
        .vertical_scrolls
        .iter()
        .find_map(|scroll| {
            let (_, content, viewport, _) = app.core.scroll_listener(*scroll)?;
            let end = content.height.0 - viewport.height.0;
            (end > 400.).then_some((*scroll, end))
        })
        .expect("scrollable transcript");
    let away = point(px(0.), px(end - 300.));
    app.scroll_offsets.insert(scroll, away);
    app.core.set_scroll_offset(scroll, away, 0);
    assert!(
        app.core
            .component_event(scroll, EventKind::Scroll, &EventPayload::Scroll(away))
    );
    app.settle();
    assert!((app.scroll_offsets[&scroll].y.0 - away.y.0).abs() < 1.);

    let [send, _] = composer_actions(&app);
    assert!(!app.accessibility[&send].state.disabled);
    assert!(
        app.core
            .component_event(send, EventKind::Press, &EventPayload::None)
    );
    app.settle();
    let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
    assert!((content.height.0 - viewport.height.0 - app.scroll_offsets[&scroll].y.0).abs() < 1.);
}

#[test]
fn marked_text_keeps_sidebar_commands_visually_available_but_protected() {
    use octarium_i18n::message::MessageId;

    let mut app = MenuHarness::new(
        &Root::new::<ComposerWorkspaceWithSidebar>(|| ()),
        1600.,
        1000.,
    );
    emit(&mut app, EditorKind::Adopted, "draft", false, 5);
    let mut copy = octarium_i18n::I18n::new(SupportedLocale::EnUs);
    let settings = app.labels[&copy.tr(MessageId::SettingsTitle, &[])];
    let create_workspace = app.labels[&copy.tr(MessageId::WorkspaceDraftOpen, &[])];
    let assert_controls = |app: &MenuHarness, composing| {
        assert_eq!(app.styles[&settings].opacity, 1.0);
        assert_eq!(app.accessibility[&settings].state.disabled, composing);
        assert_eq!(
            app.accessibility[&create_workspace].state.disabled,
            composing
        );
    };
    assert_controls(&app, false);
    emit(&mut app, EditorKind::Changed, "draft候", true, 6);
    assert_controls(&app, true);
    emit(&mut app, EditorKind::Changed, "draft候选", true, 7);
    assert_controls(&app, true);
    emit(&mut app, EditorKind::Changed, "draft", false, 5);
    assert_controls(&app, false);
}

#[test]
fn marked_text_and_selection_updates_do_not_repaint_unchanged_sibling_controls() {
    let mut app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1600., 1000.);
    emit(&mut app, EditorKind::Adopted, "draft", false, 5);
    let mut labels = octarium_i18n::I18n::new(SupportedLocale::EnUs);
    let send = app.labels[&labels.tr(
        octarium_i18n::message::MessageId::SessionSendAccessibility,
        &[],
    )];
    let add = app.labels[&labels.tr(
        octarium_i18n::message::MessageId::ComposerAttachmentAdd,
        &[],
    )];
    let tree = app.labels["Toggle directory src"];
    let file_nodes = descendants(&app, tree);
    let baseline_style = app.styles[&tree].clone();
    let baseline_disabled = app.accessibility[&tree].state.disabled;
    assert!(
        !baseline_disabled,
        "fixture must have an actionable Files row"
    );
    let mut siblings = descendants(&app, send);
    siblings.extend(descendants(&app, add));
    siblings.extend(file_nodes.iter().copied());
    let assert_files_unchanged = |app: &mut MenuHarness| {
        run(app, || {
            STATE.with(|s| {
                let slot = s.borrow();
                let state = &slot.as_ref().unwrap().0;
                publish_fixture_model(state, state.model.get_untracked());
                assert!(
                    feature_states()
                        .files
                        .is_none_or(|files| !files.window().composing.get())
                );
            })
        });
        assert_eq!(app.styles[&tree], baseline_style);
        assert_eq!(app.accessibility[&tree].state.disabled, baseline_disabled);
        assert!(app.updates.iter().all(|(id, kind)| !file_nodes.contains(id)
            || !matches!(
                *kind,
                "props" | "style" | "text" | "canvas" | "label" | "create" | "delete"
            )));
    };
    app.updates.clear();
    emit(&mut app, EditorKind::Changed, "draft候", true, 6);
    assert_files_unchanged(&mut app);
    app.updates.clear();
    for (text, head) in [
        ("draft候选", 7),
        ("draft候選", 7),
        ("draft候選", 6),
        ("draft候選", 7),
    ] {
        emit(&mut app, EditorKind::Changed, text, true, head);
    }
    let redundant: Vec<_> = app
        .updates
        .iter()
        .filter(|(id, kind)| {
            siblings.contains(id)
                && matches!(
                    *kind,
                    "props" | "style" | "text" | "canvas" | "label" | "create" | "delete"
                )
        })
        .collect();
    assert!(
        redundant.is_empty(),
        "unchanged composer/inspector siblings repainted: {redundant:?}"
    );
    let composing = run(&mut app, || {
        STATE.with(|s| s.borrow().as_ref().unwrap().1.composer.composing().get())
    });
    assert!(composing);
    app.updates.clear();
    emit(&mut app, EditorKind::Changed, "draft候選", false, 7);
    assert_files_unchanged(&mut app);
}

fn settle_editor(app: &mut MenuHarness) {
    run(app, || {
        STATE.with(|s| {
            MAILBOX.with(|m| {
                m.borrow()
                    .as_ref()
                    .unwrap()
                    .settle_editor(&s.borrow().as_ref().unwrap().0);
            })
        })
    });
}

fn composer_actions(app: &MenuHarness) -> [NodeId; 2] {
    let mut labels = octarium_i18n::I18n::new(SupportedLocale::EnUs);
    [
        app.labels[&labels.tr(
            octarium_i18n::message::MessageId::SessionSendAccessibility,
            &[],
        )],
        app.labels[&labels.tr(
            octarium_i18n::message::MessageId::ComposerAttachmentAdd,
            &[],
        )],
    ]
}

#[test]
fn ordinary_edit_skin_does_not_hide_revoked_or_unavailable_controls() {
    for fence in 0..5 {
        let mut app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1600., 1000.);
        emit(&mut app, EditorKind::Adopted, "draft", false, 5);
        settle_editor(&mut app);
        let actions = composer_actions(&app);
        emit(&mut app, EditorKind::Changed, "draftx", false, 6);
        let [send, add] = actions;
        assert!(!app.accessibility[&send].state.disabled);
        assert!(app.accessibility[&add].state.disabled);
        for id in actions {
            assert_eq!(app.styles[&id].opacity, 1.0);
        }
        run(&mut app, move || {
            STATE.with(|s| {
                let state = s.borrow().as_ref().unwrap().0.clone();
                let stores = feature_states().sessions_store().expect("sessions store");
                state.model.update(|model| match fence {
                    1 => model.connected = false,
                    2 => model.request += 1,
                    _ => {}
                });
                if fence == 0 || fence >= 3 {
                    octarium_ui_sessions::store::write(stores, |store| {
                        if fence == 0 {
                            let composer = &mut store.rows[0].composer;
                            composer.sendable = false;
                            composer.editable = false;
                            composer.removable = false;
                        } else if fence == 3 {
                            store.rows[0].composer.binding += 1;
                        } else {
                            store.rows[0].generation = Some(2);
                        }
                    });
                }
            })
        });
        for id in actions {
            assert!(
                app.accessibility[&id].state.disabled,
                "revocation fence {fence}"
            );
            assert_eq!(
                app.styles[&id].opacity,
                if id == actions[0] {
                    1.0
                } else {
                    octarium_ui_theme::design::state::DISABLED_OPACITY
                },
                "revocation fence {fence}"
            );
        }
    }
}

#[test]
fn empty_draft_changes_send_appearance_once_instead_of_per_edit() {
    let mut app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1600., 1000.);
    emit(&mut app, EditorKind::Adopted, "draft", false, 5);
    settle_editor(&mut app);
    let [send, add] = composer_actions(&app);
    emit(&mut app, EditorKind::Changed, "", false, 0);
    assert!(app.accessibility[&send].state.disabled);
    let unavailable_fill = app.styles[&send].background_color;
    assert_eq!(app.styles[&send].opacity, 1.0);
    settle_editor(&mut app);
    settle_editor(&mut app);
    // Sendability is worker authority, not guessed from the editor's text.
    run(&mut app, || {
        STATE.with(|_s| {
            octarium_ui_sessions::store::write(
                feature_states().sessions_store().expect("sessions store"),
                |store| {
                    store.rows[0].composer.sendable = false;
                },
            )
        })
    });
    assert!(app.accessibility[&send].state.disabled);
    assert_eq!(app.styles[&send].background_color, unavailable_fill);
    assert!(
        !app.accessibility[&add].state.disabled,
        "empty draft still accepts attachments"
    );
    emit(&mut app, EditorKind::Changed, "x", false, 1);
    assert_ne!(app.styles[&send].background_color, unavailable_fill);
    assert!(!app.accessibility[&send].state.disabled);
    settle_editor(&mut app);
    settle_editor(&mut app);
    assert_eq!(app.styles[&send].opacity, 1.0);
    run(&mut app, || {
        STATE.with(|_s| {
            octarium_ui_sessions::store::write(
                feature_states().sessions_store().expect("sessions store"),
                |store| {
                    store.rows[0].composer.sendable = true;
                },
            )
        })
    });
    assert!(!app.accessibility[&send].state.disabled);
    assert_eq!(app.styles[&send].opacity, 1.0);
}

#[test]
fn ordinary_append_and_delete_keep_surrounding_chrome_stable_through_edit_ack() {
    let mut app = MenuHarness::new(&Root::new::<ComposerWorkspace>(|| ()), 1600., 1000.);
    emit(&mut app, EditorKind::Adopted, "draft", false, 5);
    // The first frame must deliver the real initial Adopted/Bound receipt before
    // typing begins; native adoption itself is not worker admission.
    run(&mut app, || {
        STATE.with(|s| {
            MAILBOX.with(|m| {
                m.borrow()
                    .as_ref()
                    .unwrap()
                    .settle_editor(&s.borrow().as_ref().unwrap().0);
            })
        })
    });
    let mut labels = octarium_i18n::I18n::new(SupportedLocale::EnUs);
    let send = app.labels[&labels.tr(
        octarium_i18n::message::MessageId::SessionSendAccessibility,
        &[],
    )];
    let add = app.labels[&labels.tr(
        octarium_i18n::message::MessageId::ComposerAttachmentAdd,
        &[],
    )];
    let close = app
        .labels
        .iter()
        .find(|(label, _)| label.contains("Close") && label.contains("session"))
        .map(|(_, id)| *id)
        .unwrap();
    let tree = app.labels["Toggle directory src"];
    let targets = [send, add, close, tree];
    let mut nodes = HashSet::new();
    for id in targets {
        nodes.extend(descendants(&app, id));
        nodes.extend(ancestors(&app, id));
    }
    let baseline: Vec<_> = targets.iter().map(|id| app.styles[id].clone()).collect();
    app.updates.clear();
    for text in ["draftx", "draft", "drafty", "draft"] {
        emit(&mut app, EditorKind::Changed, text, false, text.len());
        assert!(
            !app.accessibility[&send].state.disabled,
            "Send accepts committed text while the edit is pending"
        );
        assert!(
            app.accessibility[&add].state.disabled,
            "pending edits must still block attachments"
        );
        assert_eq!(
            targets
                .iter()
                .map(|id| app.styles[id].clone())
                .collect::<Vec<_>>(),
            baseline
        );
        let pending = run(&mut app, || {
            STATE.with(|s| {
                let state = s.borrow();
                let host = &state.as_ref().unwrap().1;
                (
                    host.composer.ordinary_edit_sync(),
                    host.composer.permission_source().is_none(),
                )
            })
        });
        assert_eq!(
            pending,
            (true, true),
            "stable appearance grants no command authority"
        );
        // Real cadence: the mailbox publishes the admitted draft before the
        // exact receipt, so the row is visibly unready for at least one frame.
        run(&mut app, || {
            STATE.with(|s| {
                MAILBOX.with(|m| {
                    let state = s.borrow();
                    m.borrow()
                        .as_ref()
                        .unwrap()
                        .publish_pending_editor(&state.as_ref().unwrap().0);
                })
            })
        });
        let published = run(&mut app, || {
            STATE.with(|s| {
                let state = s.borrow();
                let host = &state.as_ref().unwrap().1;
                let unready = host
                    .composer
                    .current()
                    .with(|row| row.as_ref().is_some_and(|row| !row.composer.sendable));
                (unready, host.composer.ordinary_edit_transient())
            })
        });
        assert_eq!(
            published,
            (true, true),
            "published-but-unacknowledged draft must not withdraw the skin"
        );
        assert!(
            !app.accessibility[&send].state.disabled,
            "worker publication must not disable Send while editing"
        );
        assert_eq!(
            targets
                .iter()
                .map(|id| app.styles[id].clone())
                .collect::<Vec<_>>(),
            baseline
        );
        run(&mut app, || {
            STATE.with(|s| {
                MAILBOX.with(|m| {
                    m.borrow()
                        .as_ref()
                        .unwrap()
                        .settle_editor(&s.borrow().as_ref().unwrap().0);
                })
            })
        });
        // The retained HostModel projection is reactive: the next frame sees
        // the just-published edit version and can retire the exact ACK.
        run(&mut app, || {
            STATE.with(|s| {
                MAILBOX.with(|m| {
                    m.borrow()
                        .as_ref()
                        .unwrap()
                        .settle_editor(&s.borrow().as_ref().unwrap().0);
                })
            })
        });
        assert!(
            !app.accessibility[&send].state.disabled,
            "exact edit ACK must restore Send admission"
        );
        assert!(
            !app.accessibility[&add].state.disabled,
            "exact edit ACK must restore attachment admission"
        );
    }
    let updates: Vec<_> = app
        .updates
        .iter()
        .filter(|(id, kind)| {
            nodes.contains(id)
                && matches!(*kind, "style" | "canvas" | "frame" | "create" | "delete")
        })
        .collect();
    assert!(
        updates.is_empty(),
        "ordinary edits repainted chrome: {updates:?}"
    );
    assert_eq!(
        targets
            .iter()
            .map(|id| app.styles[id].clone())
            .collect::<Vec<_>>(),
        baseline
    );
}
