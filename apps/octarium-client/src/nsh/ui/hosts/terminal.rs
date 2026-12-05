//! Retained native terminal page over an acquired connection observation.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_ui_terminal::view::{KIND, RetainedTerminalHost, TerminalFont};

use crate::nsh::window::{ViewState, pane::projection::Pane};

/// One permanently parented native host per exact binding, never per active tab.
pub(crate) fn retained(
    state: ViewState,
    geometry: Memo<octarium_ui_surface::dock::tiling::Projection>,
    workspace_visible: Memo<bool>,
    compact: Memo<bool>,
    font: Memo<TerminalFont>,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    use crate::nsh::window::pane::{
        item::PaneItem,
        placement::{ResourceIdentity, ResourcePlacementId},
    };
    let occlusion = use_context::<octarium_ui_theme::occlusion::Occlusion>();
    let notifications = use_context::<crate::nsh::ui::notifications::Notifications>()
        .expect("retained terminals require the window toast host");
    let connection = state.connection.clone();
    let bindings = KIND.retained_bindings(state.terminal_composing, move || {
        connection.as_ref()?.terminal_bindings()
    });
    let clips = crate::nsh::host::NativeClips::capture();
    each(
        move || bindings.get(),
        |b| b.request,
        move |binding, _| {
            let _clips = clips.enter();
            let live_binding = binding;
            let binding = live_binding.get_untracked();
            let request = binding.request;
            let workspace = binding.scope.workspace().clone();
            let resource = ResourcePlacementId {
                workspace: workspace.clone(),
                identity: ResourceIdentity::Terminal {
                    binding_request: request,
                },
            };
            let placements = state.placements;
            let owner = computed(move || placements.with(|p| p.resources.get(&resource).copied()));
            let pin = signal(false);
            let pins = state.terminal_pins;
            let projections = state.terminal_projection;
            pins.update(|pins| pins.push((request, pin)));
            cleanup(move || {
                pins.update(|pins| pins.retain(|(id, _)| *id != request));
                projections.update(|p| {
                    p.remove(&request);
                });
            });
            let host_state = state.clone();
            let visible = computed(move || {
                if pin.get() {
                    return true;
                }
                if !workspace_visible.get() {
                    return false;
                }
                let Some(id) = owner.get() else {
                    return false;
                };
                if host_state.model.with(|m| {
                    m.selected.as_ref() != Some(&workspace)
                        || m.request != live_binding.get().authority_request
                        || !matches!(m.status, crate::nsh::window::model::Status::Observing)
                }) {
                    return false;
                }
                let leaf = host_state.for_leaf(id.0);
                !leaf.primary_surface.get()
                    && placements.with(|p| {
                        p.destinations
                            .get(&(workspace.clone(), id))
                            .and_then(|d| d.selected.as_ref())
                            == Some(&PaneItem::terminal(request))
                    })
            });
            let bounds = computed(move || {
                owner
                    .get()
                    .and_then(|id| {
                        geometry.with(|g| {
                            g.leaves
                                .iter()
                                .find(|(leaf, _)| *leaf == id)
                                .map(|(_, r)| *r)
                        })
                    })
                    .unwrap_or_default()
            });
            let register = state.clone();
            let observe = state.clone();
            let workspace = binding.scope.workspace().clone();
            let observed_workspace = workspace.clone();
            let link_window = state.clone();
            let link_workspace = workspace.clone();
            let focus_state = state.clone();
            let exit_state = state.clone();
            let body = KIND.retained_body(
                binding,
                |leaf| {
                    leaf.with_file_open(Rc::new(move |target| {
                        let Some(id) = owner.get_untracked() else {
                            return false;
                        };
                        let leaf = link_window.for_leaf(id.0);
                        if !visible.get_untracked()
                            || pin.get_untracked()
                            || !link_window
                                .topology
                                .with_untracked(|tree| tree.contains(id))
                        {
                            return false;
                        }
                        leaf.open_file_link(
                            &link_workspace,
                            target,
                            Some(std::rc::Rc::new(move |message, level| {
                                notifications.publish_at(message, level)
                            })),
                        )
                    }))
                    .with_focus(octarium_ui_terminal::view::TerminalFocus {
                        register: {
                            let workspace = workspace.clone();
                            Rc::new(move |focus| {
                                register.register_content_focus(
                                    workspace.clone(),
                                    PaneItem::terminal(request),
                                    crate::nsh::window::FocusTarget::Terminal,
                                    focus,
                                )
                            })
                        },
                        focused: Rc::new(move || {
                            observe.observe_content_focus(
                                &observed_workspace,
                                &PaneItem::terminal(request),
                                crate::nsh::window::FocusTarget::Terminal,
                            )
                        }),
                        is_focused: {
                            let state = state.clone();
                            let workspace = workspace.clone();
                            Rc::new(move || {
                                state.focused_content.with(|focused| {
                                    focused.as_ref().is_some_and(|(current, focus)| {
                                        current == &workspace
                                            && focus.target
                                                == crate::nsh::window::FocusTarget::Terminal
                                    })
                                })
                            })
                        },
                        content_focused: {
                            let state = state.clone();
                            Rc::new(move || state.focused_content.with(|focused| focused.is_some()))
                        },
                    })
                    .with_composing(pin)
                    .with_visibility(move || visible.get())
                    .with_touch_keys(compact)
                    .with_font(move || font.get())
                },
                RetainedTerminalHost {
                    copy,
                    recovery: Box::new(move |recovery| {
                        notifications.terminal_input(request, recovery)
                    }),
                    publish: Box::new(move |projection| {
                        projections.update(|p| {
                            p.insert(request, projection);
                        });
                    }),
                    focus: Box::new(move || {
                        focus_state.try_terminal_focus(
                            request,
                            visible.get_untracked() && !occlusion.is_some_and(|o| o.blocked()),
                        );
                    }),
                    placement: owner,
                    close_settled: Box::new(move |id| {
                        Pane::new(&exit_state.for_leaf(id.0))
                            .close_settled(&PaneItem::terminal(request));
                    }),
                },
            );
            let focus = element_ref();
            let active = state.clone();
            focus.on_focus_in(move || {
                if let Some(id) = owner.get_untracked() {
                    active.for_leaf(id.0).activate();
                }
            });
            octarium_ui_surface::dock::retained_tile_body(
                &focus,
                move || {
                    let rect = bounds.get();
                    [rect.x, rect.y, rect.width, rect.height]
                },
                move || visible.get(),
            )
            .child(octarium_ui_theme::native::clip_scope(focus, || 0.0, body))
        },
    )
}
