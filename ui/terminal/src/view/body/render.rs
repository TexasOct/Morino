//! One header-free Modern body for a retained terminal observation.
//!
//! The body renders custody; it never owns process authority. PaneHeader and tab
//! chrome belong to the shell.

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_ui_kit::style::{ModernStyled, space, typography};

use super::{
    Observation,
    actions::{terminal_actions, terminal_input_recovery},
    observation, publish_composition,
};
use crate::{
    controller::TerminalState,
    view::{
        COMPONENT, EVENT, FRAME_PROP, TerminalLeaf,
        page::{TerminalPageCopy, TerminalPageText, state_copy},
        protocol,
    },
};

/// Header-free body: one persistent native grid, honest status, explicit input
/// resume and the process-close decision. PaneHeader/tab chrome belongs to shell.
pub fn terminal_body(
    leaf: TerminalLeaf,
    attach: Option<u64>,
    copy: TerminalPageCopy,
) -> impl IntoElement {
    let observed = observation(&leaf, attach);
    assert!(
        !observed.body_mounted.get(),
        "terminal leaf body already mounted"
    );
    observed.body_mounted.set(true);
    let native_ref = element_ref();
    let focus = leaf.focus.clone();
    // The native grid's window focus bridge; the in-tree component registers
    // its own focus with the same owner.
    if let Some(focus) = &focus
        && !super::super::in_tree_grid()
    {
        let restore = native_ref;
        let alive = observed.alive.clone();
        focus.register(
            || true,
            move || {
                if alive.get() && restore.node().is_some() {
                    restore.command("restoreFocus", serde_json::Value::Null);
                    return true;
                }
                false
            },
        );
        if crate::perf::legacy() {
            // Measurement switch only: the timer that forced a whole-scene
            // repaint every 100 ms per mounted terminal.
            let timer = set_interval(Duration::from_millis(100), move || {
                native_ref.command("observeFocus", serde_json::Value::Null)
            });
            cleanup(move || timer.cancel());
        }
    }
    let Observation {
        available,
        status,
        frame,
        geometry,
        stroke,
        clipboard,
        failure,
        failure_id,
        confirmation,
        ..
    } = observed.clone();
    let actions = terminal_actions(leaf.clone(), attach, copy.clone());
    let can_cancel = actions.can_cancel_close;
    let confirmable = actions.can_confirm_close;
    let external_confirmation = leaf.external_confirmation;
    let external_input_recovery = leaf.external_input_recovery;
    // A PTY error can also be repeated in controller status. Keep unrelated
    // lifecycle detail, but do not duplicate the active pause inside the body.
    let inline_detail = computed(move || {
        let status = status.get()?;
        if status.state == TerminalState::Failed {
            return None; // The unavailable panel shows the error itself.
        }
        let detail = status.detail?;
        if external_input_recovery
            && failure_id.get().is_some()
            && failure
                .get()
                .is_some_and(|message| message.starts_with(&detail))
        {
            None
        } else {
            Some(detail)
        }
    });
    let recovery = terminal_input_recovery(leaf.clone(), attach);
    effect({
        let cancel = actions.cancel_close.clone();
        move || {
            if !external_confirmation && can_cancel.get() {
                let cancel = cancel.clone();
                on_key("escape", move |_| cancel());
            }
        }
    });
    let show_grid = computed(move || {
        available
            && status.get().is_some_and(|s| {
                matches!(
                    s.state,
                    TerminalState::Running
                        | TerminalState::Exited
                        | TerminalState::Closing
                        | TerminalState::CloseFailed
                )
            })
    });
    let occlusion = use_context::<octarium_ui_kit::occlusion::Occlusion>();
    let background = use_context::<super::super::TerminalBackgroundOpacity>()
        .map(|opacity| opacity.0)
        .or_else(octarium_ui_kit::style::current_canvas_opacity);
    let shell_composing = leaf.composing;
    let composition_observation = observed.clone();
    let owner = observed.owner;
    let grid: AnyElement = match observed.worker.clone() {
        Some(worker) if super::super::in_tree_grid() => {
            let grid = observed.nsh_grid(|| super::super::nsh::Inputs {
                notice: observed.frame,
                worker,
                font: leaf.font.clone(),
                focus: leaf.focus.clone(),
                clipboard,
                blocked: Rc::new(move || occlusion.is_some_and(|o| o.blocked())),
                active: {
                    let visible = leaf.visible.clone();
                    Rc::new(move || visible.as_ref().is_none_or(|visible| visible()))
                },
                file_open: leaf.file_open.clone(),
            });
            let touch_keys = leaf.touch_keys.unwrap_or_else(|| computed(|| false));
            let running = computed(move || {
                status.with(|status| {
                    status
                        .as_ref()
                        .is_some_and(|s| s.state == TerminalState::Running)
                }) && failure_id.get().is_none()
                    && !shell_composing.is_some_and(|s| s.get())
            });
            let keys_grid = grid.clone();
            let keys_copy = copy.clone();
            // Inset the measured grid, image layer, and pointer overlay together.
            view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .pt(px(super::super::presentation::GRID_INSET))
                .px(px(super::super::presentation::GRID_INSET))
                .pb(px(super::super::presentation::GRID_INSET_BOTTOM))
                .child(grid.view())
                .child(when(
                    move || touch_keys.get() && show_grid.get(),
                    move || keys_grid.touch_keys(running, keys_copy.clone()),
                ))
                .into_element()
        }
        Some(worker) => {
            let alive = observed.alive.clone();
            let controller = leaf.controller.clone();
            let file_open = leaf.file_open.clone();
            let file_visible = leaf.visible.clone();
            let grid = native(COMPONENT)
                .prop("fileNavigation", {
                    let has_host = file_open.is_some();
                    let visible = file_visible.clone();
                    move || {
                        serde_json::Value::Bool(
                            has_host
                                && visible.as_ref().is_none_or(|visible| visible())
                                && !occlusion.is_some_and(|o| o.blocked()),
                        )
                    }
                })
                .prop("focusBlocked", move || {
                    serde_json::json!(occlusion.is_some_and(|o| o.blocked()))
                })
                .element_ref(&native_ref)
                .prop("backgroundOpacity", move || {
                    serde_json::json!(background.map_or(1.0, |opacity| opacity.get()))
                })
                .prop("theme", move || {
                    let theme = super::super::presentation::Theme::for_current_preset(
                        nsh_core::element::dark(),
                    );
                    controller.set_default_colors(theme.foreground, theme.background);
                    serde_json::to_value(theme).expect("terminal theme")
                })
                .prop("clipboard", move || {
                    clipboard
                        .get()
                        .map(|(serial, text)| serde_json::json!({ "serial": serial, "text": text }))
                        .unwrap_or(serde_json::Value::Null)
                })
                .prop("stroke", move || {
                    stroke
                        .get()
                        .and_then(|v| serde_json::to_value(v).ok())
                        .unwrap_or(serde_json::Value::Null)
                })
                .prop("geometry", move || {
                    geometry
                        .get()
                        .and_then(|v| serde_json::to_value(v).ok())
                        .unwrap_or(serde_json::Value::Null)
                })
                .prop("displayActive", {
                    let visible = leaf.visible.clone();
                    let composing = observed.composing;
                    move || {
                        // The host decides visibility, including whether an NSH card
                        // covers this slot. `Occlusion::blocked()` is focus custody,
                        // not pixels: focus-only guards (notifications, layout
                        // overlays) set it while covering nothing, so hiding on it
                        // made the grid invisible until an IME composition pinned it.
                        // Marked text still pins display during composition.
                        serde_json::Value::Bool(
                            composing.get() || visible.as_ref().is_none_or(|visible| visible()),
                        )
                    }
                })
                .prop(FRAME_PROP, move || {
                    frame
                        .get()
                        .and_then(|notice| serde_json::to_value(notice).ok())
                        .unwrap_or(serde_json::Value::Null)
                })
                .on_native_event(move |event: &NativeEvent| {
                    if !alive.get() || !owner.is_live() {
                        return;
                    }
                    if event.name.as_ref() == "focused" {
                        return;
                    }
                    if event.name.as_ref() == super::super::COMPOSITION_EVENT {
                        if let Some(marked) = event.data.as_bool() {
                            publish_composition(&composition_observation, shell_composing, marked);
                        }
                        return;
                    }
                    if event.name.as_ref() == super::super::FILE_OPEN_EVENT {
                        use super::super::{links, mailbox};
                        use octarium_ui_kit::file_links::LinkTarget;
                        if file_visible.as_ref().is_none_or(|visible| visible())
                            && !occlusion.is_some_and(|o| o.blocked())
                            && let Ok(click) =
                                serde_json::from_value::<links::Click>(event.data.clone())
                            && frame
                                .get_untracked()
                                .is_some_and(|notice| notice.same_generation(click.notice))
                            && let Some(current) = mailbox::resolve(click.notice)
                            && click.notice.same_generation(mailbox::Notice::of(&current))
                            && let Some(target) = links::target(
                                &current,
                                click.row,
                                click.column,
                                click.allow_plain_path,
                            )
                            && links::original(&target) == click.original
                        {
                            match target {
                                LinkTarget::File(target) => {
                                    if let Some(open) = &file_open {
                                        open(&target);
                                    }
                                }
                                LinkTarget::External(url) => {
                                    drop(nsh_core::element::open_url(url));
                                }
                                _ => {}
                            }
                        }
                        return;
                    }
                    if event.name.as_ref() != EVENT {
                        return;
                    }
                    let result = serde_json::from_value::<protocol::Event>(event.data.clone())
                        .map_err(|error| error.to_string())
                        .and_then(|event| worker.submit(event));
                    if let Err(error) = result
                        && failure_id.get().is_none()
                    {
                        // Refused keys while paused do not replace the exact
                        // failure or republish its recovery toast.
                        failure.set(Some(error));
                    }
                });
            #[cfg(target_os = "macos")]
            let grid = if crate::view::termini_enabled() {
                let tick = observed.termini_tick;
                grid.prop("terminiTick", move || serde_json::Value::from(tick.get()))
            } else {
                grid
            };
            let grid = match leaf.font.clone() {
                Some(font) => grid.prop("font", move || {
                    let font = font();
                    serde_json::to_value(protocol::Font {
                        size: Some(font.effective_size()),
                        family: font.family,
                        line_height_scale: font.line_height_scale,
                    })
                    .unwrap_or(serde_json::Value::Null)
                }),
                None => grid,
            };
            octarium_ui_kit::native::present(
                grid,
                view().flex_1().w_full().min_w(px(0.0)).min_h(px(0.0)),
                |grid| grid.flex_1().w_full().min_w(px(0.0)).min_h(px(0.0)),
            )
        }
        None => view().into_element(),
    };
    let confirm = view()
        .flex_col()
        .flex_none()
        .gap(px(space::SM))
        .mx(px(space::SM))
        .mt(px(space::SM))
        .p(px(space::MD))
        .rounded(px(octarium_ui_kit::style::shape::DRAWER_GROUP))
        .bg(octarium_ui_kit::style::wash_surface())
        .border(px(octarium_ui_kit::style::dimension::BORDER))
        .border_color(octarium_ui_kit::style::line_border())
        .style_when(
            move || external_confirmation || confirmation.get().is_none(),
            |s| s.hidden(),
        )
        .child(
            text({
                let copy = copy.clone();
                move || copy(TerminalPageText::ConfirmCloseTitle)
            })
            .modern_type(typography::UI),
        )
        .child(
            text({
                let copy = copy.clone();
                move || copy(TerminalPageText::ConfirmCloseDetail)
            })
            .modern_secondary(),
        )
        .child(
            view()
                .flex_row()
                .gap(px(space::SM))
                .child(
                    octarium_ui_kit::button::labeled_button(
                        octarium_ui_kit::button::ButtonTone::Secondary,
                        octarium_ui_kit::button::ButtonSize::Default,
                        "close",
                    )
                    .accessibility_label({
                        let copy = copy.clone();
                        move || Some(copy(TerminalPageText::Cancel).into())
                    })
                    .disabled(move || !can_cancel.get())
                    .on_press({
                        let cancel = actions.cancel_close.clone();
                        move || cancel()
                    })
                    .child(text({
                        let copy = copy.clone();
                        move || copy(TerminalPageText::Cancel)
                    })),
                )
                .child(
                    octarium_ui_kit::button::labeled_button(
                        octarium_ui_kit::button::ButtonTone::DangerSoft,
                        octarium_ui_kit::button::ButtonSize::Default,
                        "square",
                    )
                    .accessibility_label({
                        let copy = copy.clone();
                        move || Some(copy(TerminalPageText::Close).into())
                    })
                    .disabled(move || !confirmable.get())
                    .on_press({
                        let confirm = actions.confirm_close.clone();
                        move || confirm()
                    })
                    .child(text({
                        let copy = copy.clone();
                        move || copy(TerminalPageText::Close)
                    })),
                ),
        );
    let notify = use_context::<super::super::TerminalFeedback>();
    let last = std::cell::RefCell::new(Vec::new());
    effect({
        let copy = copy.clone();
        move || {
            use octarium_ui_kit::design::FeedbackLevel;
            let mut messages = Vec::new();
            if !(external_input_recovery && failure_id.get().is_some())
                && let Some(error) = failure.get()
            {
                messages.push((copy(TerminalPageText::Error(error)), FeedbackLevel::Error));
            }
            if let Some(detail) = inline_detail.get() {
                messages.push((
                    copy(TerminalPageText::Error(detail)),
                    FeedbackLevel::Warning,
                ));
            }
            if let Some(reason) = status.get().and_then(|s| s.input_wait) {
                use crate::controller::PointerClaimError;
                messages.push((
                    copy(match reason {
                        PointerClaimError::OwnedByOtherMount => {
                            TerminalPageText::WaitingForInputOwner
                        }
                        PointerClaimError::PendingOperation => {
                            TerminalPageText::WaitingForInputOperation
                        }
                        PointerClaimError::GenerationChanged => TerminalPageText::StartingDetail,
                    }),
                    FeedbackLevel::Info,
                ));
            }
            let mut unique = Vec::new();
            messages.retain(|message| {
                if unique.contains(&message.0) {
                    false
                } else {
                    unique.push(message.0.clone());
                    true
                }
            });
            if let Some(notify) = &notify {
                for (message, level) in &messages {
                    if !message.is_empty() && !last.borrow().contains(&(message.clone(), *level)) {
                        (notify.0)(message.clone(), *level);
                    }
                }
            }
            *last.borrow_mut() = messages;
        }
    });
    // Standalone embedders without a shell recovery toast retain the explicit
    // Resume action. The production shell supplies that action in its toast.
    let recovery_action = view()
        .style_when(
            move || external_input_recovery || failure_id.get().is_none(),
            |s| s.hidden(),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .px(px(space::MD))
                .py(px(space::SM))
                .bg(octarium_ui_kit::style::wash_surface())
                .border_b(px(octarium_ui_kit::style::dimension::BORDER))
                .border_color(octarium_ui_kit::style::line_border())
                .style_when(
                    move || external_input_recovery || failure_id.get().is_none(),
                    |s| s.hidden(),
                )
                .child(
                    text({
                        let copy = copy.clone();
                        move || copy(TerminalPageText::InputPaused)
                    })
                    .modern_secondary(),
                )
                .child(
                    octarium_ui_kit::button::labeled_button(
                        octarium_ui_kit::button::ButtonTone::Secondary,
                        octarium_ui_kit::button::ButtonSize::Default,
                        "refresh-cw",
                    )
                    .accessibility_label({
                        let copy = copy.clone();
                        move || Some(copy(TerminalPageText::Resume).into())
                    })
                    .disabled(move || !recovery.can_resume.get())
                    .on_press({
                        let resume = recovery.resume.clone();
                        move || {
                            if let Some(id) = failure_id.get() {
                                resume(id);
                            }
                        }
                    })
                    .child(text({
                        let copy = copy.clone();
                        move || copy(TerminalPageText::Resume)
                    })),
                ),
        );
    let notice_text = computed({
        let copy = copy.clone();
        move || {
            if show_grid.get() {
                return None;
            }
            let status = status.get();
            let state = status.as_ref().map_or(TerminalState::Idle, |s| s.state);
            if available
                && state == TerminalState::Failed
                && status.as_ref().is_some_and(|s| s.no_process)
            {
                return Some((
                    copy(TerminalPageText::RestoreUnavailable),
                    copy(TerminalPageText::RestoreMissingSessionDetail),
                ));
            }
            let title = if available {
                state_copy(state, status.as_ref().and_then(|s| s.exit))
            } else {
                TerminalPageText::Unavailable
            };
            let detail = if !available {
                TerminalPageText::Error(failure.get().unwrap_or_default())
            } else {
                match state {
                    TerminalState::Launching => TerminalPageText::StartingDetail,
                    TerminalState::Idle if attach.is_some() => TerminalPageText::AttachDetail,
                    TerminalState::Idle => TerminalPageText::IdleDetail,
                    TerminalState::Failed => {
                        TerminalPageText::Error(status.and_then(|s| s.detail).unwrap_or_default())
                    }
                    _ => TerminalPageText::EndedDetail,
                }
            };
            Some((copy(title), copy(detail)))
        }
    });
    let notice = when(
        move || notice_text.get().is_some(),
        move || {
            octarium_ui_kit::surface::empty_state(
                "terminal",
                move || {
                    notice_text
                        .get()
                        .map_or_else(String::new, |(title, _)| title)
                },
                move || {
                    notice_text
                        .get()
                        .map_or_else(String::new, |(_, detail)| detail)
                },
            )
        },
    );
    // Entry operations live only in PaneOptions. No duplicate page/header/tab.
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .modern_pane()
        // The retained Dock ancestor owns the outline and lower-corner clip.
        // An independent body radius would introduce a second top seam.
        .rounded_none()
        .when(!external_confirmation, |s| s.child(confirm))
        .child(recovery_action)
        .child(
            view()
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .style_when(move || !show_grid.get(), |s| s.hidden())
                .child(grid)
                .children(octarium_ui_kit::style::reading_edge_fades_insets(
                    super::super::presentation::GRID_INSET,
                    super::super::presentation::GRID_INSET_BOTTOM,
                )),
        )
        .child(notice)
}
