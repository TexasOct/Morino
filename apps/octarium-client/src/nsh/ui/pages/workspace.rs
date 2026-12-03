//! Workspace landing, pane layout and retained native hosts.
mod inspector;
use std::{cell::RefCell, rc::Rc};

pub(in crate::nsh) use inspector::workspace_inspector_for_handoff;
#[cfg(test)]
pub(in crate::nsh) use inspector::{
    opening_inspector_space, register_files_for_test, workspace_inspector,
};
use nsh_core::prelude::*;
use octarium_ui_theme::style::{ModernStyled, dimension, space, typography};

use crate::nsh::{
    ui::{dock::pane_card, hosts::terminal as terminal_hosts, shell::layout::Layout},
    window::{ViewState, model::Status, pane::projection::Pane},
};

pub(in crate::nsh) fn workspace_landing(
    state: ViewState,
    layout: Layout,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> View {
    use octarium_i18n::message::MessageId;
    let model = state.model;
    let draft = state.clone();
    let drawer = layout.navigation_overlay_open;
    let select = state.clone();
    let tr = move |id| copy.with(|i18n| i18n.borrow_mut().tr(id, &[]));
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .items_center()
        .justify_center()
        .p(px(space::XL))
        .child(
            view()
                .flex_col()
                .w_full()
                .max_w(px(dimension::READING_MAX))
                .gap(px(space::MD))
                .child(text(move || tr(MessageId::ShellNoWorkspace)).modern_type(typography::UI))
                .child(text(move || tr(MessageId::ShellNoWorkspaceDetail)).modern_secondary())
                .child(each(
                    move || model.with(|m| m.workspaces.clone()),
                    |row| row.key.clone(),
                    move |row, _| {
                        let select = select.clone();
                        let workspace_layout = layout.clone();
                        octarium_ui_component::button::labeled_button(
                            octarium_ui_component::button::ButtonTone::Secondary,
                            octarium_ui_component::button::ButtonSize::Default,
                            "folder",
                        )
                        .on_press(move || {
                            let key = row.get_untracked().key;
                            if select.is_current_workspace(&key) {
                                return;
                            }
                            select.select_workspace(key);
                            workspace_layout.open_session(&select);
                        })
                        .child(text(move || row.get().title))
                    },
                ))
                .child(
                    octarium_ui_component::button::labeled_button(
                        octarium_ui_component::button::ButtonTone::Secondary,
                        octarium_ui_component::button::ButtonSize::Default,
                        "plus",
                    )
                    .on_press(move || {
                        if draft.open_draft(None) {
                            drawer.set(false);
                        }
                    })
                    .child(text(move || tr(MessageId::WorkspaceDraftOpen))),
                ),
        )
}

pub(in crate::nsh) fn workspace_visible(
    state: &ViewState,
    settings_open: Signal<bool>,
) -> Memo<bool> {
    let state = state.clone();
    computed(move || {
        !settings_open.get()
            && state.page.get() == crate::nsh::window::Page::Workspace
            && !state.first_send_held()
    })
}

/// Keep one inset frame for both the workspace landing and the selected workspace.
pub(in crate::nsh) fn workspace_area(layout: &Layout, visible: Memo<bool>) -> View {
    let gap = layout.gap;
    octarium_ui_surface::window::retained_page(move || !visible.get())
        .relative()
        .flex_row()
        .px(move || px(gap.get()))
        .pb(move || px(gap.get()))
}

fn workspace_opening(
    opening: Memo<bool>,
    state: ViewState,
    size: Signal<(f32, f32)>,
    gap: Memo<f32>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> View {
    use octarium_i18n::message::MessageId;
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .style_when(move || !opening.get(), |s| s.hidden())
        .child(each(
            move || {
                if !opening.get() {
                    return Vec::new();
                }
                let (width, height) = size.get();
                state.topology.with(|tree| {
                    tree.display(width, height, gap.get(), dimension::SPLIT_PANE_MIN)
                        .leaves
                })
            },
            |(leaf, _)| *leaf,
            move |leaf, _| {
                view()
                    .test_id("workspace-opening-pane")
                    .absolute()
                    .left(move || px(leaf.get().1.x))
                    .top(move || px(leaf.get().1.y))
                    .w(move || px(leaf.get().1.width))
                    .h(move || px(leaf.get().1.height))
                    .child(octarium_ui_component::surface::loading_state(move || {
                        copy.with(|i18n| {
                            i18n.borrow_mut().tr(MessageId::StatusOpeningWorkspace, &[])
                        })
                    }))
            },
        ))
}

/// One permanent relative parent; splitting never reparents a native editor.
pub(in crate::nsh) fn workspace_tiles(
    state: ViewState,
    layout: Layout,
    ui_family: Memo<Option<String>>,
    presentation: (
        Memo<bool>,
        Option<Memo<Option<octarium_ui_surface::dock::tiling::LeafId>>>,
    ),
    content_fonts: (Memo<String>, Memo<octarium_ui_terminal::view::TerminalFont>),
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    syntax: Option<octarium_ui_syntax::service::SyntaxService>,
) -> impl IntoElement {
    use crate::nsh::ui::dock::projection as tiles;
    let (file_family, terminal_font) = content_fonts;
    let (workspace_visible, early_header) = presentation;
    let model = state.model;
    let opening = computed(move || model.with(|model| model.status == Status::OpeningWorkspace));
    let show_opening = computed(move || workspace_visible.get() && opening.get());
    let workspace_visible = computed(move || workspace_visible.get() && !opening.get());
    let size = signal((0.0, 0.0));
    // Internal seams reserve only the divider stroke, not the shell's outer inset.
    let gap = computed(|| dimension::BORDER);
    let projection = tiles::projection(state.clone(), size, gap, dimension::SPLIT_PANE_MIN);
    if let Some(connection) = state.connection.clone() {
        let model = state.model;
        let git_connection = connection.clone();
        effect(move || {
            let visible = workspace_visible.get();
            let (request, service) =
                model.with(|m| (m.request, visible.then(|| m.service.clone()).flatten()));
            git_connection.set_git_demand(request, service);
        });
        let state = state.clone();
        let inspector_page = layout.subagents_visible;
        let inspector_open = layout.inspector_open();
        let inspector_session = state.active_session();
        let scope = computed(move || {
            state
                .model
                .with(|m| (m.request, m.service.clone(), m.selected.clone()))
        });
        let wanted = computed(move || {
            let (request, service, workspace) = scope.get();
            if opening.get() {
                return (request, None, Default::default(), None);
            }
            let mut visible: std::collections::HashSet<_> =
                if workspace_visible.get() && service.is_some() && workspace.is_some() {
                    state.topology.with(|topology| {
                        projection.with(|p| {
                            p.leaves
                                .iter()
                                .filter_map(|(leaf, _)| {
                                    if !topology.contains(*leaf) {
                                        return None;
                                    }
                                    let owner = state.for_leaf(leaf.0);
                                    let key = owner
                                        .primary_surface
                                        .get()
                                        .then(|| owner.selected.get())
                                        .flatten()?;
                                    (Some(&key.workspace) == workspace.as_ref()).then_some(key)
                                })
                                .collect()
                        })
                    })
                } else {
                    Default::default()
                };
            if let Some(first_session) = state.model.with(|model| state.first_send_reading(model)) {
                visible.insert(first_session);
            }
            let inspector =
                (workspace_visible.get() && inspector_open.get() && inspector_page.get())
                    .then(|| inspector_session.get())
                    .flatten()
                    .filter(|key| Some(&key.workspace) == workspace.as_ref());
            (request, service, visible, inspector)
        });
        effect(move || {
            let (request, service, visible, inspector) = wanted.get();
            connection.set_reading_demand(request, service, visible, inspector);
        });
    }
    let git_lifecycle = state.clone();
    effect(move || {
        let current = model.with(|m| m.git.scope.clone());
        git_lifecycle
            .retain_tabs(|item| crate::nsh::ui::dock::git::keep_tab(item, current.as_ref()));
    });
    let card_layout = layout.clone();
    let drag_root = element_ref();
    let mut dock = octarium_ui_surface::window::retained_page(move || {
        opening.get()
            || (!workspace_visible.get()
                && early_header.is_none_or(|header| header.get().is_none()))
    })
    .element_ref(&drag_root)
    .test_id("workspace-dock-tiles")
    .relative()
    .child(tiles::retained(state.clone(), projection, move |leaf| {
        let pane = Pane::new(&leaf);
        let id = leaf.leaf_id();
        let chrome = computed(move || {
            workspace_visible.get() || early_header.is_some_and(|header| header.get() == Some(id))
        });
        pane_card(
            leaf,
            card_layout.clone(),
            pane,
            (chrome, workspace_visible),
            ui_family,
            copy,
        )
        .into_element()
    }));
    let compact_editor = layout.compact_editor();
    let opening_state = state.clone();
    dock = dock.child(crate::nsh::ui::hosts::file::retained(
        state.clone(),
        projection,
        workspace_visible,
        computed(move || !compact_editor.get()),
        file_family,
        copy,
        syntax,
    ));
    dock = dock.child(terminal_hosts::retained(
        state.clone(),
        projection,
        workspace_visible,
        layout.compact,
        terminal_font,
        copy,
    ));
    let host_state = state.clone();
    let host_layout = layout.clone();
    let retained = state.clone();
    dock = dock.child(crate::nsh::ui::hosts::session::readings(
        retained,
        move |key, hosts| {
            let placement_state = host_state.clone();
            let leaf = computed(move || {
                hosts.with(|hosts| {
                    hosts
                        .iter()
                        .find_map(|host| placement_state.host_leaf(&host.id))
                })
            });
            let rect = computed(move || {
                let leaf = leaf.get()?;
                projection.with(|p| {
                    p.leaves
                        .iter()
                        .find(|(known, _)| *known == leaf)
                        .map(|(_, rect)| *rect)
                })
            });
            let reading_state = host_state.clone();
            let reading_visible = computed(move || {
                let Some(leaf) = leaf.get() else {
                    return false;
                };
                let owner = reading_state.for_leaf(leaf.0);
                workspace_visible.get()
                    && rect.get().is_some()
                    && owner.primary_surface.get()
                    && owner.selected_host().is_some_and(|selected| {
                        hosts.with(|hosts| hosts.iter().any(|host| host.id == selected.id))
                    })
            });
            let visible = computed(move || {
                rect.get().is_some()
                    && (reading_visible.get()
                        || hosts
                            .with(|hosts| hosts.iter().any(|host| host.composer.composing().get())))
            });
            let mut layout = host_layout.clone();
            layout.conversation_visible = visible;
            let focus = element_ref();
            let focus_state = host_state.clone();
            focus.on_focus_in(move || {
                if let Some(host) = hosts.with_untracked(|hosts| {
                    hosts
                        .iter()
                        .find(|host| focus_state.can_focus_host(host))
                        .cloned()
                }) {
                    focus_state.focus_host(&host);
                }
            });
            let clip_state = host_state.clone();
            octarium_ui_surface::dock::retained_tile_body(
                &focus,
                move || {
                    let rect = rect.get().unwrap_or_default();
                    [rect.x, rect.y, rect.width, rect.height]
                },
                move || visible.get(),
            )
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(octarium_ui_theme::native::clip_scope(
                focus,
                || 0.0,
                move || {
                    provide_context(octarium_ui_theme::style::AnimationActive(reading_visible));
                    crate::nsh::ui::conversation::conversation_reading(
                        clip_state.clone(),
                        layout.clone(),
                        reading_visible,
                        hosts,
                        Some(key.clone()),
                        ui_family,
                        copy,
                    )
                    .into_element()
                },
            ))
            .into_element()
        },
    ));
    // NSH orders siblings, so these layers must be peers of the retained body
    // slots, not children of an unlayered wrapper.
    dock = dock
        .child(
            view()
                .absolute()
                .inset_0()
                .z_index(2)
                .pointer_events(PointerEvents::BoxNone)
                .style_when(move || !workspace_visible.get(), |s| s.hidden())
                .child(tiles::handles(state.clone(), projection, gap, copy)),
        )
        .child(
            crate::nsh::window::drag::overlay(state, drag_root, projection, gap, size.read_only())
                .style_when(move || !workspace_visible.get(), |s| s.hidden()),
        );
    // Measure the available space even with the pane layer hidden. Its first
    // visible frame can then use the final split rectangles and reading hosts.
    view()
        .flex_1()
        .relative()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .on_layout(move |bounds: &Bounds<Points>| {
            size.set((bounds.size.width.0, bounds.size.height.0))
        })
        .child(dock)
        .child(workspace_opening(
            show_opening,
            opening_state,
            size,
            gap,
            copy,
        ))
}
