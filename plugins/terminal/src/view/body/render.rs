//! One header-free Modern body for a retained terminal observation.
//!
//! The body renders custody; it never owns process authority. PaneHeader and tab
//! chrome belong to the shell.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone},
    occlusion::Occlusion,
    style::{ModernStyled, shape::DRAWER_GROUP, space, typography},
};
use nsh_core::prelude::*;
use serde_json::Value;

use super::{
    super::{
        COMPOSITION_EVENT, FILE_OPEN_EVENT, TerminalBackgroundOpacity, TerminalFeedback,
        nsh::Inputs, presentation::Theme,
    },
    Observation,
    actions::{terminal_actions, terminal_input_recovery},
    observation, publish_composition,
};
use crate::{
    controller::TerminalState,
    view::{
        COMPONENT, EVENT, FRAME_PROP, TerminalLeaf,
        page::{TerminalPageCopy, TerminalPageText, state_copy},
        protocol::{Event, Font},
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
        focus_pending,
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
    let needs_focus_confirm = computed(move || {
        available
            && status
                .get()
                .is_some_and(|s| s.state == TerminalState::Running && !s.focus_owned)
    });
    let show_grid = computed(move || {
        available
            && status.get().is_some_and(|s| {
                (s.state == TerminalState::Running && s.focus_owned)
                    || matches!(
                        s.state,
                        TerminalState::Exited | TerminalState::Closing | TerminalState::CloseFailed
                    )
                    || (s.state == TerminalState::Failed
                        && !s.no_process
                        && frame.with(Option::is_some))
            })
    });
    // The native grid's window focus bridge; the in-tree component registers
    // its own focus with the same owner.
    let auto_focus_on_grid = Rc::new(Cell::new(false));
    if let Some(focus) = &focus
        && !super::super::in_tree_grid()
    {
        let restore = native_ref;
        let alive = observed.alive.clone();
        focus.register(
            || true,
            move || {
                if alive.get() && show_grid.get_untracked() && restore.node().is_some() {
                    restore.command("restoreFocus", Value::Null);
                    return true;
                }
                false
            },
        );
    }
    if !super::super::in_tree_grid() {
        let restore = native_ref;
        let auto_focus = auto_focus_on_grid.clone();
        effect(move || {
            if show_grid.get() && auto_focus.replace(false) && restore.node().is_some() {
                restore.command("restoreFocus", Value::Null);
            }
        });
    }
    let pane_size = signal(None::<nsh_core::Size<Points>>);
    let focus_receipt: Rc<RefCell<Option<crate::controller::AppliedResult>>> =
        Rc::new(RefCell::new(None));
    effect({
        let focus_receipt = focus_receipt.clone();
        move || {
            if !needs_focus_confirm.get() {
                focus_pending.set(false);
                focus_receipt.borrow_mut().take();
            }
        }
    });
    {
        let focus_receipt = focus_receipt.clone();
        let alive = observed.alive.clone();
        let auto_focus_err = auto_focus_on_grid.clone();
        let task = set_interval(std::time::Duration::from_millis(16), move || {
            if !alive.get() {
                return;
            }
            let outcome = {
                let mut slot = focus_receipt.borrow_mut();
                match slot.as_mut().map(|rx| rx.try_recv()) {
                    Some(Ok(applied)) => {
                        slot.take();
                        Some(applied.result)
                    }
                    Some(Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)) => {
                        slot.take();
                        Some(Err("Terminal focus confirmation disconnected".into()))
                    }
                    Some(Err(tokio::sync::mpsc::error::TryRecvError::Empty)) | None => None,
                }
            };
            match outcome {
                Some(Ok(())) => {
                    // Keep `focus_pending` set until `status.focus_owned` flips
                    // true and the effect on `!needs_focus_confirm` clears it.
                }
                Some(Err(error)) => {
                    focus_pending.set(false);
                    auto_focus_err.set(false);
                    if failure_id.get().is_none() {
                        failure.set(Some(error));
                    }
                }
                None => {}
            }
        });
        cleanup(move || task.cancel());
    }
    let on_confirm_focus: Rc<dyn Fn()> = {
        let controller = leaf.controller.clone();
        let font_fn = leaf.font.clone();
        let touch_keys_sig = leaf.touch_keys;
        let focus_receipt = focus_receipt.clone();
        let auto_focus_claim = auto_focus_on_grid.clone();
        let alive = observed.alive.clone();
        Rc::new(move || {
            if !alive.get() || focus_pending.get_untracked() {
                return;
            }
            let Some(current) = status.get_untracked() else {
                return;
            };
            if current.generation == 0 || current.state != TerminalState::Running {
                return;
            }
            let size = pane_size.get_untracked().map(|sz| {
                let font = font_fn.as_ref().map(|f| f()).unwrap_or_default();
                let touch_keys_visible = touch_keys_sig.is_some_and(|tk| tk.get_untracked());
                super::super::nsh::estimate_terminal_size_for_body(sz, touch_keys_visible, &font)
            });
            focus_pending.set(true);
            auto_focus_claim.set(true);
            match controller.claim_focus(current.generation, size) {
                Ok(receipt) => {
                    *focus_receipt.borrow_mut() = Some(receipt);
                    controller.wake_observation();
                }
                Err(error) => {
                    focus_pending.set(false);
                    auto_focus_claim.set(false);
                    if failure_id.get_untracked().is_none() {
                        failure.set(Some(error));
                    }
                }
            }
        })
    };
    let occlusion = use_context::<Occlusion>();
    effect({
        let controller = leaf.controller.clone();
        move || {
            let theme = Theme::for_current_preset(nsh_core::element::dark());
            controller.set_default_colors(theme.foreground, theme.background);
        }
    });
    let background = use_context::<TerminalBackgroundOpacity>()
        .map(|opacity| opacity.0)
        .or_else(ui_kit::style::current_canvas_opacity);
    let shell_composing = leaf.composing;
    let composition_observation = observed.clone();
    let owner = observed.owner;
    let grid: AnyElement = match observed.worker.clone() {
        Some(worker) if super::super::in_tree_grid() => {
            let touch_keys = leaf.touch_keys.unwrap_or_else(|| computed(|| false));
            let font = leaf.font.clone();
            let focus = leaf.focus.clone();
            let visible = leaf.visible.clone();
            let file_open = leaf.file_open.clone();
            let shell_cwd = leaf.shell_cwd;
            let shell_progress = leaf.shell_progress;
            let frame_signal = observed.frame;
            let keys_copy = copy.clone();
            let controller = leaf.controller.clone();
            let auto_focus = auto_focus_on_grid.clone();
            when(
                move || show_grid.get(),
                move || {
                    controller.wake_observation();
                    let grid = super::super::nsh::Grid::new(Inputs {
                        notice: frame_signal,
                        worker: worker.clone(),
                        font: font.clone(),
                        focus: focus.clone(),
                        clipboard,
                        blocked: Rc::new(move || occlusion.is_some_and(|o| o.blocked())),
                        active: {
                            let visible = visible.clone();
                            Rc::new(move || {
                                status.get().is_none_or(|s| s.focus_owned)
                                    && visible.as_ref().is_none_or(|visible| visible())
                            })
                        },
                        file_open: file_open.clone(),
                        shell_cwd,
                        shell_progress,
                        auto_focus: auto_focus.replace(false),
                    });
                    grid.setup();
                    let running = computed(move || {
                        status.with(|status| {
                            status
                                .as_ref()
                                .is_some_and(|s| s.state == TerminalState::Running && s.focus_owned)
                        }) && failure_id.get().is_none()
                            && !shell_composing.is_some_and(|s| s.get())
                    });
                    let keys_grid = grid.clone();
                    let keys_copy = keys_copy.clone();
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .child(super::super::nsh::grid_container().child(grid.view()))
                        .child(when(
                            move || touch_keys.get() && show_grid.get(),
                            move || keys_grid.touch_keys(running, keys_copy.clone()),
                        ))
                        .into_element()
                },
            )
            .into_element()
        }
        Some(worker) => {
            let alive = observed.alive.clone();
            let file_open = leaf.file_open.clone();
            let file_visible = leaf.visible.clone();
            let grid = native(COMPONENT)
                .prop("fileNavigation", {
                    let has_host = file_open.is_some();
                    let visible = file_visible.clone();
                    move || {
                        Value::Bool(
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
                    let theme = Theme::for_current_preset(nsh_core::element::dark());
                    serde_json::to_value(theme).expect("terminal theme")
                })
                .prop("clipboard", move || {
                    clipboard
                        .get()
                        .map(|(serial, text)| serde_json::json!({ "serial": serial, "text": text }))
                        .unwrap_or(Value::Null)
                })
                .prop("stroke", move || {
                    stroke
                        .get()
                        .and_then(|v| serde_json::to_value(v).ok())
                        .unwrap_or(Value::Null)
                })
                .prop("geometry", move || {
                    geometry
                        .get()
                        .and_then(|v| serde_json::to_value(v).ok())
                        .unwrap_or(Value::Null)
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
                        Value::Bool(
                            show_grid.get()
                                && (composing.get()
                                    || visible.as_ref().is_none_or(|visible| visible())),
                        )
                    }
                })
                .prop(FRAME_PROP, move || {
                    frame
                        .get()
                        .and_then(|notice| serde_json::to_value(notice).ok())
                        .unwrap_or(Value::Null)
                })
                .on_native_event(move |event: &NativeEvent| {
                    if !alive.get() || !owner.is_live() {
                        return;
                    }
                    if event.name.as_ref() == "focused" {
                        return;
                    }
                    if event.name.as_ref() == COMPOSITION_EVENT {
                        if let Some(marked) = event.data.as_bool() {
                            publish_composition(&composition_observation, shell_composing, marked);
                        }
                        return;
                    }
                    if event.name.as_ref() == FILE_OPEN_EVENT {
                        use morino_ui_kit::file_links::LinkTarget;

                        use super::super::{links, mailbox};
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
                    let result = if status
                        .get_untracked()
                        .is_some_and(|s| s.state == TerminalState::Running && !s.focus_owned)
                    {
                        Ok(())
                    } else {
                        serde_json::from_value::<Event>(event.data.clone())
                            .map_err(|error| error.to_string())
                            .and_then(|event| worker.submit(event))
                    };
                    if let Err(error) = result
                        && failure_id.get().is_none()
                    {
                        // Refused keys while paused do not replace the exact
                        // failure or republish its recovery toast.
                        failure.set(Some(error));
                    }
                });
            let grid = match leaf.font.clone() {
                Some(font) => grid.prop("font", move || {
                    let font = font();
                    serde_json::to_value(Font {
                        size: Some(font.effective_size()),
                        family: font.family,
                        line_height_scale: font.line_height_scale,
                    })
                    .unwrap_or(Value::Null)
                }),
                None => grid,
            };
            ui_kit::native::present(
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
        .rounded(px(DRAWER_GROUP))
        .bg(ui_kit::style::wash_surface())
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
                    ui_kit::button::labeled_button(
                        ButtonTone::Secondary,
                        ButtonSize::Default,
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
                    ui_kit::button::labeled_button(
                        ButtonTone::DangerSoft,
                        ButtonSize::Default,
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
    let notify = use_context::<TerminalFeedback>();
    let last = RefCell::new(Vec::new());
    effect({
        let copy = copy.clone();
        move || {
            use morino_ui_kit::design::FeedbackLevel;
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
                .bg(ui_kit::style::wash_surface())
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
                    ui_kit::button::labeled_button(
                        ButtonTone::Secondary,
                        ButtonSize::Default,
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
            if show_grid.get() || needs_focus_confirm.get() {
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
            view()
                .absolute()
                .inset_0()
                .flex_col()
                .child(ui_kit::surface::empty_state(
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
                ))
        },
    );
    let focus_confirm = when(move || needs_focus_confirm.get(), {
        let copy = copy.clone();
        move || {
            view().absolute().inset_0().flex_col().child(
                ui_kit::surface::empty_state(
                    "terminal",
                    {
                        let copy = copy.clone();
                        move || copy(TerminalPageText::FocusTitle)
                    },
                    {
                        let copy = copy.clone();
                        move || copy(TerminalPageText::FocusDetail)
                    },
                )
                .child(
                    view().pt(px(space::XS)).child(
                        ui_kit::button::labeled_button(
                            ButtonTone::Primary,
                            ButtonSize::Medium,
                            "terminal",
                        )
                        .test_id("terminal-focus-confirm")
                        .disabled(move || focus_pending.get())
                        .on_press({
                            let on_confirm_focus = on_confirm_focus.clone();
                            move || on_confirm_focus()
                        })
                        .child(text({
                            let copy = copy.clone();
                            move || {
                                copy(if focus_pending.get() {
                                    TerminalPageText::FocusSwitching
                                } else {
                                    TerminalPageText::FocusAction
                                })
                            }
                        })),
                    ),
                ),
            )
        }
    });
    let in_tree = super::super::in_tree_grid();
    // Entry operations live only in PaneOptions. No duplicate page/header/tab.
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        // The outer Card(surface="pane") owns the pane fill and corner clip;
        // the terminal grid reveals it in vibrancy mode via backgroundOpacity
        // / reveal_workspace and paints solid in solid mode.
        .when(!external_confirmation, |s| s.child(confirm))
        .child(recovery_action)
        .child(
            view()
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| {
                    pane_size.set(Some(bounds.size));
                })
                .child(
                    view()
                        .relative()
                        .flex_1()
                        .w_full()
                        .h_full()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .style_when(
                            move || !show_grid.get(),
                            move |s| {
                                if in_tree {
                                    s.opacity(0.0).pointer_events(PointerEvents::None)
                                } else {
                                    s.hidden()
                                }
                            },
                        )
                        .child(grid),
                )
                .child(focus_confirm)
                .child(notice),
        )
}
