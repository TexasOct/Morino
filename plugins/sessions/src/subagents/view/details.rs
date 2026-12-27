//! Exact-target inspector facts, producer steps and retained child evidence.
use std::{cell::RefCell, collections::HashSet};

use crate::message::style::typography::TOOL_COMMAND;
use morino_domain::session::subagents::{SubagentActivity, SubagentNodeKind, SubagentState};
use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone},
    design::FeedbackLevel,
    style::{
        self, ColorRole, ModernStyled, dimension,
        shape::DRAWER_GROUP,
        space::{MD, SM, XS},
        typography,
        weight::MEDIUM,
    },
};
use nsh_core::prelude::*;

use super::{
    SubagentsFeedback,
    copy::{SubagentsCopy, tr},
    panel::{Identity, Inspect, Source, kind_label, state_label},
    reading,
};
use crate::{
    style::{
        dimension::{
            AGENT_DETAIL_GAP, AGENT_DETAIL_INSET_X, AGENT_DETAIL_INSET_Y, AGENT_STEP_GAP,
            AGENT_STEP_INSET_Y, INSPECTOR_TOOLBAR_GAP, INSPECTOR_TOOLBAR_INSET_BOTTOM,
            INSPECTOR_TOOLBAR_INSET_TOP, INSPECTOR_TOOLBAR_INSET_X,
        },
        typography::{AGENT_DETAIL, AGENT_STEP},
    },
    subagents::{model::inventory_rows, view_model::InspectionIntent},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Details,
    Task,
    Transcript,
    Output,
    Raw,
}

#[derive(Clone, PartialEq)]
struct Step {
    owner: Identity,
    key: String,
    label: String,
    state: SubagentState,
    attention: bool,
}

#[derive(Clone, PartialEq)]
struct Current {
    source: Source,
    selected: Identity,
    label: String,
    kind: SubagentNodeKind,
    state: SubagentState,
    attention: bool,
    steps: Vec<Step>,
}

fn attention(activity: Option<&SubagentActivity>) -> bool {
    activity
        .and_then(|activity| activity.state.as_deref())
        .is_some_and(|state| matches!(state, "needs-attention" | "needs_attention"))
}

fn current(source: Source, selected: Identity) -> Option<Current> {
    if selected.scope != source.scope {
        return None;
    }
    let rows = inventory_rows(
        source.view.inventory.as_deref(),
        source.view.observed.as_deref(),
        &HashSet::new(),
    );
    let at = rows
        .iter()
        .position(|row| row.key == selected.key && row.observation == selected.target)?;
    let row = &rows[at];
    let steps = rows[at + 1..]
        .iter()
        .take_while(|step| step.depth > row.depth)
        .filter(|step| {
            matches!(
                step.kind,
                SubagentNodeKind::Step | SubagentNodeKind::HostStep
            )
        })
        .map(|step| Step {
            owner: selected.clone(),
            key: step.key.clone(),
            label: step.label.clone(),
            state: step.state,
            attention: attention(step.activity.as_ref()),
        })
        .collect();
    Some(Current {
        label: row.label.clone(),
        kind: row.kind,
        state: row.state,
        attention: attention(row.activity.as_ref()),
        steps,
        source,
        selected,
    })
}

fn inspection_available(source: &Source, selected: &Identity) -> bool {
    source.connected
        && source.view.connected
        && selected.target.is_some()
        && source.view.inspection.enabled
        && source.view.inspection.scope.as_ref().is_some_and(|scope| {
            scope.connection == selected.scope.request
                && Some(scope.lease.generation) == selected.scope.runtime
                && Some(&scope.lease.service) == selected.scope.service.as_ref()
                && scope.lease.session == selected.scope.session
                && Some(scope.incarnation) == selected.scope.incarnation
        })
}

#[derive(Clone, Copy)]
pub(super) struct Details {
    current: Memo<Option<Current>>,
    tab: Signal<Tab>,
    local_error: Signal<Option<(Identity, u64, String)>>,
}

impl Details {
    pub(super) fn bind(
        source: Memo<Option<Source>>,
        selected: Signal<Option<Identity>>,
        _copy: SubagentsCopy,
    ) -> Self {
        Self {
            current: computed(move || current(source.get()?, selected.get()?)),
            tab: signal(Tab::Details),
            local_error: signal(None),
        }
    }

    pub(super) fn toolbar(
        self,
        composing: Memo<bool>,
        inspect: Inspect,
        copy: SubagentsCopy,
    ) -> impl IntoElement {
        view()
            .flex_row()
            .items_center()
            .gap(px(INSPECTOR_TOOLBAR_GAP))
            .pt(px(INSPECTOR_TOOLBAR_INSET_TOP))
            .px(px(INSPECTOR_TOOLBAR_INSET_X))
            .pb(px(INSPECTOR_TOOLBAR_INSET_BOTTOM))
            .child(
                ui_kit::button::labeled_button(
                    ButtonTone::Secondary,
                    ButtonSize::Default,
                    "refresh-cw",
                )
                .disabled_style(move |s| {
                    s.opacity(move || {
                        style::availability_opacity(
                            self.current.get().is_none_or(|current| {
                                !inspection_available(&current.source, &current.selected)
                            }),
                            1.0,
                        )
                    })
                })
                .disabled(move || {
                    composing.get()
                        || self.current.get().is_none_or(|current| {
                            !inspection_available(&current.source, &current.selected)
                        })
                })
                .accessibility_label(move || {
                    Some(SharedString::from(tr(
                        copy,
                        inspect_label(self.current.get().as_ref()),
                    )))
                })
                .child(text(move || {
                    tr(copy, inspect_label(self.current.get().as_ref()))
                }))
                .on_press(move || {
                    if composing.get_untracked() {
                        return;
                    }
                    let Some(current) = self.current.get_untracked() else {
                        return;
                    };
                    let source = current.source;
                    let selected = current.selected;
                    if !inspection_available(&source, &selected) {
                        return;
                    }
                    let view = source.view.inspection;
                    let (Some(scope), Some(target)) = (view.scope, selected.target.clone()) else {
                        return;
                    };
                    let result = inspect(
                        source.scope.request,
                        InspectionIntent {
                            scope,
                            target,
                            generation: view.generation,
                        },
                    );
                    self.local_error
                        .set(result.err().map(|error| (selected, view.generation, error)));
                }),
            )
    }

    pub(super) fn body(self, composing: Memo<bool>, copy: SubagentsCopy) -> impl IntoElement {
        let conversation = computed(move || {
            let current = self.current.get()?;
            if current.source.view.inspection.target != current.selected.target
                || current.selected.target.is_none()
            {
                return None;
            }
            current.source.view.inspection.reading.clone()
        });
        let notify = use_context::<SubagentsFeedback>();
        let last = RefCell::new(None);
        effect(move || {
            let next = (
                self.current.get().map(|current| current.selected),
                self.status(copy),
            );
            if last.borrow().as_ref() != Some(&next) {
                if !next.1.is_empty()
                    && let Some(notify) = &notify
                {
                    let level = self.current.get().map_or(FeedbackLevel::Info, |current| {
                        let inspection = &current.source.view.inspection;
                        if self
                            .local_error
                            .get()
                            .is_some_and(|(identity, generation, _)| {
                                identity == current.selected && generation == inspection.generation
                            })
                            || inspection.error.as_ref().is_some_and(|(target, _)| {
                                current.selected.target.as_ref() == Some(target)
                            })
                        {
                            FeedbackLevel::Error
                        } else if !inspection_available(&current.source, &current.selected) {
                            FeedbackLevel::Warning
                        } else {
                            FeedbackLevel::Info
                        }
                    });
                    (notify.0)(next.1.clone(), level);
                }
                *last.borrow_mut() = Some(next);
            }
        });
        let steps = computed(move || {
            self.current
                .get()
                .map_or_else(Vec::new, |current| current.steps)
        });
        view()
            .flex_col()
            .min_w(px(0.0))
            .mt(px(AGENT_DETAIL_GAP))
            .px(px(AGENT_DETAIL_INSET_X))
            .py(px(AGENT_DETAIL_INSET_Y))
            .modern_type(AGENT_DETAIL)
            .style_when(move || self.current.get().is_none(), |style| style.hidden())
            .child(
                text(move || {
                    self.current
                        .get()
                        .map_or_else(String::new, |current| current.label)
                })
                .modern_type(crate::style::typography::AGENT_DETAIL_HEADING)
                .font_weight(MEDIUM)
                .text_color(style::color(ColorRole::Text)),
            )
            .child(
                text(move || {
                    self.current.get().map_or_else(String::new, |current| {
                        tr(copy, state_label(current.state, current.attention).0)
                    })
                })
                .text_color(style::color(ColorRole::Muted)),
            )
            // No open-chat command: the public source has no such capability.
            // Never parse opaque bounded evidence into typed model/runtime facts.
            .child(
                view()
                    .flex_col()
                    .my(px(AGENT_DETAIL_GAP))
                    .px(px(MD))
                    .py(px(XS))
                    .bg(style::wash_surface())
                    .rounded(px(DRAWER_GROUP))
                    .child(self.fact(copy, crate::i18n::SessionsMessage::SubagentsDetailRole))
                    .child(self.fact(copy, crate::i18n::SessionsMessage::SubagentsDetailSource))
                    .child(self.fact(copy, crate::i18n::SessionsMessage::SubagentsDetailModel))
                    .child(self.fact(copy, crate::i18n::SessionsMessage::SubagentsDetailProvider))
                    .child(self.fact(copy, crate::i18n::SessionsMessage::SubagentsDetailThinking))
                    .child(self.fact(copy, crate::i18n::SessionsMessage::SubagentsDetailContext)),
            )
            .child(
                text(move || tr(copy, crate::i18n::SessionsMessage::SubagentsProgress))
                    .modern_type(crate::style::typography::AGENT_DETAIL_HEADING)
                    .font_weight(MEDIUM),
            )
            .child(
                text(move || tr(copy, crate::i18n::SessionsMessage::SubagentsNoSteps))
                    .modern_type(AGENT_STEP)
                    .text_color(style::color(ColorRole::Muted))
                    .style_when(move || !steps.get().is_empty(), |style| style.hidden()),
            )
            .child(each(
                move || steps.get(),
                |step| (step.owner.clone(), step.key.clone()),
                move |step, _| {
                    let state = computed(move || {
                        let step = step.get();
                        (step.state, step.attention)
                    });
                    view()
                        .flex_row()
                        .items_center()
                        .min_w(px(0.0))
                        .gap(px(AGENT_STEP_GAP))
                        .py(px(AGENT_STEP_INSET_Y))
                        .modern_type(AGENT_STEP)
                        .text_color(style::color(ColorRole::Muted))
                        .accessible(true)
                        .role(AccessibilityRole::Text)
                        .label(move || {
                            let step = step.get();
                            format!(
                                "{} · {}",
                                step.label,
                                tr(copy, state_label(step.state, step.attention).0)
                            )
                        })
                        .child(dynamic(move || {
                            let (state, attention) = state.get();
                            style::icon(state_label(state, attention).1)
                                .w(px(dimension::DISCLOSURE_ICON))
                                .h(px(dimension::DISCLOSURE_ICON))
                                .style_when(
                                    move || {
                                        state == SubagentState::Running
                                            && !attention
                                            && style::animations_active()
                                    },
                                    |s| s.animate_spin(),
                                )
                                .text_color(style::color(if state == SubagentState::Complete {
                                    ColorRole::Success
                                } else if attention
                                    || matches!(
                                        state,
                                        SubagentState::Failed | SubagentState::Rejected
                                    )
                                {
                                    ColorRole::Danger
                                } else if matches!(
                                    state,
                                    SubagentState::Running | SubagentState::Queued
                                ) {
                                    ColorRole::Link
                                } else {
                                    ColorRole::Muted
                                }))
                        }))
                        .child(text(move || step.get().label).flex_1().min_w(px(0.0)))
                },
            ))
            .child(
                ui_kit::style::quiet_scroll()
                    .horizontal()
                    .min_w(px(0.0))
                    .child(
                        ui_kit::control::segmented_track()
                            .child(segment(
                                copy,
                                composing,
                                self.tab,
                                Tab::Details,
                                crate::i18n::SessionsMessage::SessionStructuredDetails,
                                "info",
                            ))
                            .child(segment(
                                copy,
                                composing,
                                self.tab,
                                Tab::Task,
                                crate::i18n::SessionsMessage::SubagentsTask,
                                "file-text",
                            ))
                            .child(segment(
                                copy,
                                composing,
                                self.tab,
                                Tab::Transcript,
                                crate::i18n::SessionsMessage::SubagentsTranscript,
                                "message-square",
                            ))
                            .child(segment(
                                copy,
                                composing,
                                self.tab,
                                Tab::Output,
                                crate::i18n::SessionsMessage::SubagentsOutput,
                                "file-text",
                            ))
                            .child(segment(
                                copy,
                                composing,
                                self.tab,
                                Tab::Raw,
                                crate::i18n::SessionsMessage::SubagentsRaw,
                                "code",
                            )),
                    ),
            )
            // The canonical renderer stays mounted through tabs, selection and refresh.
            .child(
                view()
                    .flex_col()
                    .min_w(px(0.0))
                    .style_when(
                        move || self.tab.get() != Tab::Transcript,
                        |style| style.hidden(),
                    )
                    .child(reading::child_conversation(conversation, copy)),
            )
            .child(
                ui_kit::surface::code_box()
                    .mt(px(SM))
                    .style_when(
                        move || self.tab.get() == Tab::Transcript,
                        |style| style.hidden(),
                    )
                    .child(
                        text(move || {
                            self.current.get().map_or_else(String::new, |current| {
                                evidence_text(
                                    copy,
                                    &current.source,
                                    &current.selected,
                                    self.tab.get(),
                                )
                            })
                        })
                        .style_when(
                            move || self.tab.get() == Tab::Raw,
                            |style| {
                                style
                                    .modern_type(TOOL_COMMAND)
                                    .font_family(typography::FILE_TREE_FAMILY)
                            },
                        )
                        .text_color(style::color(ColorRole::Muted)),
                    ),
            )
    }

    fn fact(self, copy: SubagentsCopy, label: crate::i18n::SessionsMessage) -> impl IntoElement {
        ui_kit::row::key_value_row(
            move || tr(copy, label),
            move || {
                self.current
                    .get()
                    .map_or_else(String::new, |current| fact_value(copy, &current, label))
            },
        )
    }

    fn status(self, copy: SubagentsCopy) -> String {
        let Some(current) = self.current.get() else {
            return String::new();
        };
        let source = current.source;
        let selected = current.selected;
        if let Some((identity, generation, error)) = self.local_error.get()
            && identity == selected
            && generation == source.view.inspection.generation
        {
            return error;
        }
        let inspection = &source.view.inspection;
        if let Some((target, error)) = &inspection.error
            && selected.target.as_ref() == Some(target)
        {
            return error.clone();
        }
        if selected.target.is_some()
            && inspection.target == selected.target
            && !inspection.status.is_empty()
        {
            return inspection.status.clone();
        }
        if !inspection_available(&source, &selected) {
            tr(
                copy,
                crate::i18n::SessionsMessage::SubagentsSnapshotUnavailable,
            )
        } else {
            String::new()
        }
    }
}

fn fact_value(
    copy: SubagentsCopy,
    current: &Current,
    label: crate::i18n::SessionsMessage,
) -> String {
    match label {
        crate::i18n::SessionsMessage::SubagentsDetailRole => tr(copy, kind_label(current.kind)),
        crate::i18n::SessionsMessage::SubagentsDetailSource => current
            .selected
            .target
            .as_ref()
            .map(|target| target.identity.provider_id.clone())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| tr(copy, crate::i18n::SessionsMessage::SubagentsNoData)),
        _ => tr(copy, crate::i18n::SessionsMessage::SubagentsNoData),
    }
}

fn inspect_label(current: Option<&Current>) -> crate::i18n::SessionsMessage {
    if current.is_some_and(|current| {
        current.selected.target.is_some()
            && current.source.view.inspection.target == current.selected.target
    }) {
        crate::i18n::SessionsMessage::SubagentsRefresh
    } else {
        crate::i18n::SessionsMessage::SubagentsInspect
    }
}

fn segment(
    copy: SubagentsCopy,
    composing: Memo<bool>,
    selected: Signal<Tab>,
    value: Tab,
    label: crate::i18n::SessionsMessage,
    icon: &'static str,
) -> impl IntoElement {
    style::segmented_option(icon)
        .selected(move || selected.get() == value)
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || composing.get())
        .accessibility_label(move || Some(SharedString::from(tr(copy, label))))
        .child(text(move || tr(copy, label)))
        .on_press(move || {
            if !composing.get_untracked() {
                selected.set(value);
            }
        })
}

fn evidence_text(copy: SubagentsCopy, source: &Source, selected: &Identity, tab: Tab) -> String {
    let inspection = &source.view.inspection;
    if selected.target.is_some()
        && inspection.target == selected.target
        && let Some(evidence) = &inspection.evidence
    {
        let payload = match tab {
            Tab::Details => &evidence.facts,
            Tab::Task => &evidence.task,
            Tab::Transcript => &evidence.transcript,
            Tab::Output => &evidence.output,
            Tab::Raw => &evidence.source,
        };
        return format!(
            "{}\n\n{}",
            tr(copy, crate::i18n::SessionsMessage::SubagentsEvidenceNotice),
            bounded(copy, payload)
        );
    }
    if let Some(saved) = source.view.saved.iter().find(|saved| {
        selected
            .target
            .as_ref()
            .is_some_and(|target| target.identity == saved.identity)
    }) {
        let payload = match tab {
            Tab::Task => saved.task.as_deref(),
            Tab::Output => saved.output.as_deref(),
            _ => None,
        };
        return format!(
            "{}\n{}\n\n{}",
            tr(copy, crate::i18n::SessionsMessage::SubagentsSavedNotice),
            if saved.truncated {
                tr(copy, crate::i18n::SessionsMessage::SubagentsTruncated)
            } else {
                String::new()
            },
            payload.map_or_else(
                || tr(copy, crate::i18n::SessionsMessage::SubagentsAbsent),
                |payload| bounded(copy, payload)
            )
        );
    }
    tr(copy, crate::i18n::SessionsMessage::SubagentsAbsent)
}

fn bounded(copy: SubagentsCopy, value: &str) -> String {
    const MAX_CHARS: usize = 16_384;
    let mut chars = value.chars();
    let mut result: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        result.push_str(&format!(
            "\n[{}]",
            tr(
                copy,
                crate::i18n::SessionsMessage::SubagentsDisplayTruncated
            )
        ));
    }
    result
}
