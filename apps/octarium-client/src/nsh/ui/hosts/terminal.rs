//! Retained native terminal page over an acquired connection observation.
use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_ui_terminal::view::{
    TerminalFont, TerminalLeaf, localize_terminal_page_text, observe_terminal_tab_agent,
    terminal_actions, terminal_body, terminal_input_recovery, terminal_tab_state,
};

pub(crate) use crate::nsh::window::pane::terminal::Projection;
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
    if octarium_ui_terminal::perf::enabled() {
        // One report owner per window; per-terminal reporters would multiply
        // process-wide deltas. Also carries the opt-in memory line.
        set_interval(Duration::from_secs(5), || {
            octarium_ui_terminal::perf::report();
            if let Some(stats) = octarium_ui_terminal::memory::snapshot() {
                // Explicit developer diagnostic: fixed numeric counters only,
                // never terminal/chat text, paths, titles or input.
                eprintln!("terminal-memory {stats:?}");
            }
        });
    } else if octarium_ui_terminal::memory::enabled() {
        set_interval(Duration::from_secs(5), || {
            if let Some(stats) = octarium_ui_terminal::memory::snapshot() {
                // Explicit developer diagnostic: fixed numeric counters only,
                // never terminal/chat text, paths, titles or input.
                eprintln!("terminal-memory {stats:?}");
            }
        });
    }
    use octarium_ui_terminal::perf::{Counter, count};
    count(Counter::SceneRender);
    let bindings = signal_with(Vec::new(), SignalEquals::Never);
    let connection = state.connection.clone();
    let composing = state.terminal_composing;
    set_interval(Duration::from_millis(16), move || {
        count(Counter::BindingsTick);
        if !composing.get_untracked()
            && let Some(next) = connection.as_ref().and_then(|c| c.terminal_bindings())
            && bindings.with_untracked(|old| old != &next)
        {
            bindings.set(next);
        }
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
            let agent_kind = binding
                .agent_intent
                .as_ref()
                .and_then(|intent| intent.kind());
            let agent = observe_terminal_tab_agent(binding.controller.clone());
            let link_window = state.clone();
            let link_workspace = workspace.clone();
            let leaf = TerminalLeaf::new(binding.controller, binding.scope, binding.opener)
                .with_file_open(Rc::new(move |target| {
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
                                        && focus.target == crate::nsh::window::FocusTarget::Terminal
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
                .with_external_confirmation()
                .with_external_input_recovery()
                .with_visibility(move || visible.get())
                .with_touch_keys(compact)
                .with_font(move || font.get());
            notifications.terminal_input(request, terminal_input_recovery(leaf.clone(), None));
            let translations = Rc::new(move |message| {
                copy.with(|i18n| localize_terminal_page_text(&mut i18n.borrow_mut(), message))
            });
            let actions = terminal_actions(leaf.clone(), None, translations.clone());
            let tab_state = terminal_tab_state(leaf.clone(), None, translations.clone());
            projections.update(|p| {
                p.insert(
                    request,
                    Projection {
                        request,
                        actions,
                        state: tab_state,
                        agent_kind,
                        agent,
                    },
                );
            });
            let focus_state = state.clone();
            set_interval(Duration::from_millis(16), move || {
                count(Counter::FocusTick);
                focus_state.try_terminal_focus(
                    request,
                    visible.get_untracked() && !occlusion.is_some_and(|o| o.blocked()),
                );
            });
            // Ctrl-D at a shell prompt ends the process with code zero. The tab
            // then has nothing to keep alive: retire it exactly like its × would,
            // without a decision dialog for a process that is already gone.
            let clean_exit = octarium_ui_terminal::view::terminal_clean_exit(leaf.clone(), None);
            let exit_state = state.clone();
            let retired = signal(false);
            effect(move || {
                if retired.get() || !clean_exit.get() {
                    return;
                }
                let Some(id) = owner.get_untracked() else {
                    return;
                };
                retired.set(true);
                Pane::new(&exit_state.for_leaf(id.0)).close_settled(&PaneItem::terminal(request));
            });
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
            .child(octarium_ui_theme::native::clip_scope(
                focus,
                || 0.0,
                move || terminal_body(leaf.clone(), None, translations.clone()).into_element(),
            ))
        },
    )
}
