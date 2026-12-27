//! Selected-session readonly inventory in the Modern auxiliary pane.
//! Shared inventory_rows owns correspondence, nesting, filtering and order.
use std::{collections::HashSet, rc::Rc};

use morino_api::{ServiceId, SessionKey};
use morino_domain::session::subagents::{
    SubagentNodeKind, SubagentState,
    observation::{ObservationFreshness, ObservationTarget},
};
#[cfg(test)]
use morino_domain::settings::locale::SupportedLocale;
#[cfg(test)]
use morino_plugin_sdk::i18n::I18n;
use morino_plugin_sdk::i18n::message::UiValue;
use morino_ui_kit::{
    self as ui_kit,
    style::{
        self, ColorRole, ModernStyled, dimension,
        motion::FEEDBACK_MS,
        space, typography,
        weight::{MEDIUM, SELECTED_ROW},
    },
};
use nsh_core::prelude::*;

use super::{
    copy::{SubagentsCopy, args, tr},
    details,
};
use crate::{
    style::{
        dimension::{AGENT_LIST_INSET_X, AGENT_ROW_INSET_X, AGENT_STEP_ICON, AGENT_TITLE_GAP},
        typography::{AGENT_META, AGENT_TITLE},
    },
    subagents::{
        model::{Row, inventory_rows},
        view_model::{InspectionIntent, SubagentsView},
    },
};

/// The exact selected source the pane reads. The caller derives it from its
/// connection request, observed service and selected session row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    pub request: u64,
    pub runtime: Option<u64>,
    pub service: Option<ServiceId>,
    pub session: SessionKey,
    pub incarnation: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Identity {
    pub(super) scope: Scope,
    pub(super) key: String,
    pub(super) target: Option<ObservationTarget>,
}

// Copy shared facts for reactive equality; this is not a second row reducer.
#[derive(Clone, PartialEq)]
struct NativeRow {
    identity: Identity,
    generation: u64,
    label: String,
    facts: String,
    state: SubagentState,
    kind: SubagentNodeKind,
    freshness: Option<ObservationFreshness>,
    attention: bool,
    depth: usize,
    branch: bool,
}

impl NativeRow {
    fn from_shared(copy: SubagentsCopy, scope: &Scope, generation: u64, row: Row) -> Self {
        let mut facts = Vec::new();
        let attention = row
            .activity
            .as_ref()
            .and_then(|activity| activity.state.as_deref())
            .is_some_and(|state| matches!(state, "needs-attention" | "needs_attention"));
        if let Some(elapsed) = row.elapsed {
            facts.push(args(
                copy,
                crate::i18n::SessionsMessage::SubagentsReportedElapsed,
                &[(
                    "duration",
                    UiValue::Text(format!("{:.1}", elapsed.as_secs_f64())),
                )],
            ));
        }
        if let Some(updated) = row.updated_at {
            facts.push(args(
                copy,
                crate::i18n::SessionsMessage::SubagentsUpdatedAt,
                &[("value", UiValue::Text(updated.to_string()))],
            ));
        }
        if let Some(activity) = row.activity {
            if let Some(state) = activity.state {
                facts.push(args(
                    copy,
                    crate::i18n::SessionsMessage::SubagentsActivity,
                    &[("state", UiValue::Text(state))],
                ));
            }
            if let Some(tool) = activity.current_tool {
                facts.push(args(
                    copy,
                    crate::i18n::SessionsMessage::SessionToolTitle,
                    &[("name", UiValue::Text(tool))],
                ));
            }
            if let Some(turns) = activity.turn_count {
                facts.push(args(
                    copy,
                    crate::i18n::SessionsMessage::SubagentsTurns,
                    &[("count", UiValue::Unsigned(turns))],
                ));
            }
            if let Some(tools) = activity.tool_count {
                facts.push(args(
                    copy,
                    crate::i18n::SessionsMessage::SubagentsTools,
                    &[("count", UiValue::Unsigned(tools))],
                ));
            }
            if let Some(time) = activity.last_activity_at {
                facts.push(args(
                    copy,
                    crate::i18n::SessionsMessage::SubagentsLastActivity,
                    &[("value", UiValue::Text(time.to_string()))],
                ));
            }
            if let Some(time) = activity.current_tool_started_at {
                facts.push(args(
                    copy,
                    crate::i18n::SessionsMessage::SubagentsToolStarted,
                    &[("value", UiValue::Text(time.to_string()))],
                ));
            }
        }
        if let Some(host) = row.host {
            facts.push(args(
                copy,
                crate::i18n::SessionsMessage::SubagentsHost,
                &[("kind", UiValue::Text(format!("{host:?}")))],
            ));
        }
        Self {
            identity: Identity {
                scope: scope.clone(),
                key: row.key,
                target: row.observation,
            },
            generation,
            label: row.label,
            facts: facts.join(" · "),
            state: row.state,
            kind: row.kind,
            freshness: row.freshness,
            attention,
            depth: row.depth,
            branch: row.branch,
        }
    }

    fn accessibility_label(&self, copy: SubagentsCopy) -> String {
        format!(
            "{} · {} · {}",
            self.label,
            tr(copy, kind_label(self.kind)),
            tr(copy, state_label(self.state, self.attention).0)
        )
    }
}

#[derive(Clone, Default, PartialEq)]
struct Disclosure {
    scope: Option<Scope>,
    generation: u64,
    collapsed: HashSet<String>,
}

#[derive(Clone, PartialEq)]
pub struct Source {
    pub scope: Scope,
    pub view: SubagentsView,
    /// Daemon connection, distinct from the subagent observer's own `connected`.
    pub connected: bool,
}

/// Explicit Inspect/Refresh. Return the admission refusal, if any, for display;
/// the request owner revalidates the intent and keeps the original receipt.
pub type Inspect = Rc<dyn Fn(u64, InspectionIntent) -> Result<(), String>>;

#[derive(Clone, Copy)]
struct Panel {
    source: Memo<Option<Source>>,
    disclosure: Signal<Disclosure>,
    rows: Memo<Vec<NativeRow>>,
    selected: Signal<Option<Identity>>,
}

impl Panel {
    fn bind(source: Memo<Option<Source>>, copy: SubagentsCopy) -> Self {
        let disclosure = signal(Disclosure::default());
        effect(move || {
            let source = source.get();
            let scope = source.as_ref().map(|source| source.scope.clone());
            let keys = source
                .as_ref()
                .map(|source| {
                    inventory_rows(
                        source.view.inventory.as_deref(),
                        source.view.observed.as_deref(),
                        &HashSet::new(),
                    )
                    .into_iter()
                    .map(|row| row.key)
                    .collect::<HashSet<_>>()
                })
                .unwrap_or_default();
            let next = disclosure.with_untracked(|current| {
                let mut next = current.clone();
                if next.scope != scope {
                    next.scope = scope;
                    next.generation = next.generation.wrapping_add(1);
                    next.collapsed.clear();
                }
                next.collapsed.retain(|key| keys.contains(key));
                (next != *current).then(|| (current.clone(), next))
            });
            if let Some((expected, next)) = next {
                spawn(async move {
                    if disclosure.with_untracked(|current| current == &expected) {
                        let _ = disclosure.try_set(next);
                    }
                });
            }
        });
        let rows = computed(move || {
            let Some(source) = source.get() else {
                return Vec::new();
            };
            let disclosure = disclosure.get();
            let empty = HashSet::new();
            let scope_matches = disclosure.scope.as_ref() == Some(&source.scope);
            let generation = if scope_matches {
                disclosure.generation
            } else {
                disclosure.generation.wrapping_add(1)
            };
            let collapsed = if scope_matches {
                &disclosure.collapsed
            } else {
                &empty
            };
            inventory_rows(
                source.view.inventory.as_deref(),
                source.view.observed.as_deref(),
                collapsed,
            )
            .into_iter()
            .map(|row| NativeRow::from_shared(copy, &source.scope, generation, row))
            .collect()
        });
        Self {
            source,
            disclosure,
            rows,
            selected: signal(None),
        }
    }

    fn toggle(&self, identity: &Identity, generation: u64) {
        let Some(source) = self.source.get_untracked() else {
            return;
        };
        if source.scope != identity.scope {
            return;
        }
        let mut disclosure = self.disclosure.get_untracked();
        let scope_matches = disclosure.scope.as_ref() == Some(&identity.scope);
        let expected_generation = if scope_matches {
            disclosure.generation
        } else {
            disclosure.generation.wrapping_add(1)
        };
        if generation != expected_generation {
            return;
        }
        // Revalidate the full target too: epoch rotation must reject an already
        // queued callback even when the shared display key survives reconnect.
        let eligible = inventory_rows(
            source.view.inventory.as_deref(),
            source.view.observed.as_deref(),
            &HashSet::new(),
        )
        .into_iter()
        .any(|row| row.branch && row.key == identity.key && row.observation == identity.target);
        if !eligible {
            return;
        }
        if !scope_matches {
            disclosure.scope = Some(identity.scope.clone());
            disclosure.generation = expected_generation;
            disclosure.collapsed.clear();
        }
        if !disclosure.collapsed.remove(&identity.key) {
            disclosure.collapsed.insert(identity.key.clone());
        }
        self.disclosure.set(disclosure);
    }

    fn select(&self, identity: &Identity, generation: u64) {
        let Some(source) = self.source.get_untracked() else {
            return;
        };
        if source.scope != identity.scope {
            return;
        }
        let disclosure = self.disclosure.get_untracked();
        let scope_matches = disclosure.scope.as_ref() == Some(&identity.scope);
        let expected_generation = if scope_matches {
            disclosure.generation
        } else {
            disclosure.generation.wrapping_add(1)
        };
        if generation != expected_generation {
            return;
        }
        if inventory_rows(
            source.view.inventory.as_deref(),
            source.view.observed.as_deref(),
            &HashSet::new(),
        )
        .iter()
        .any(|row| row.key == identity.key && row.observation == identity.target)
        {
            if !scope_matches {
                self.disclosure.set(Disclosure {
                    scope: Some(identity.scope.clone()),
                    generation: expected_generation,
                    collapsed: HashSet::new(),
                });
            }
            self.selected.set(Some(identity.clone()));
        }
    }

    fn element(
        self,
        composing: Memo<bool>,
        inspect: Inspect,
        copy: SubagentsCopy,
    ) -> impl IntoElement {
        let details = details::Details::bind(self.source, self.selected, copy);
        let empty_copy = computed(move || {
            (
                tr(copy, crate::i18n::SessionsMessage::SubagentsEmptyTitle),
                tr(copy, crate::i18n::SessionsMessage::SubagentsEmptyDetail),
            )
        });
        view()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .child(details.toolbar(composing, inspect, copy))
            .child(
                text(move || {
                    availability(self.source.get().as_ref())
                        .into_iter()
                        .map(|id| tr(copy, id))
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .modern_type(AGENT_META)
                .text_color(style::color(ColorRole::Muted))
                .px(px(AGENT_LIST_INSET_X))
                .py(px(dimension::AGENT_FACT_INSET_Y))
                .style_when(
                    move || availability(self.source.get().as_ref()).is_empty(),
                    |s| s.hidden(),
                ),
            )
            .child(
                ui_kit::style::quiet_scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .child(
                        view()
                            .flex_col()
                            .w_full()
                            .min_w(px(0.0))
                            .child(
                                view()
                                    .flex_col()
                                    .min_w(px(0.0))
                                    .px(px(AGENT_LIST_INSET_X))
                                    .style_when(style::is_mobile_layout, |s| {
                                        s.px(px(space::MOBILE_PAGE_X))
                                            .py(px(space::MOBILE_SECTION_GAP))
                                            .gap(px(space::MOBILE_LIST_GAP))
                                    })
                                    .child(each(
                                        move || self.rows.get(),
                                        |row| (row.identity.clone(), row.generation),
                                        move |row, _| self.row(row, composing, copy),
                                    ))
                                    .child(details.body(composing, copy)),
                            )
                            .child(when(
                                move || {
                                    self.rows.get().is_empty()
                                        && availability(self.source.get().as_ref()).is_empty()
                                },
                                move || {
                                    ui_kit::surface::empty_state(
                                        "bot",
                                        move || empty_copy.get().0,
                                        move || empty_copy.get().1,
                                    )
                                },
                            ))
                            .child(self.observation_notes(composing, copy)),
                    ),
            )
    }

    fn row(
        self,
        row: ReadSignal<NativeRow>,
        composing: Memo<bool>,
        copy: SubagentsCopy,
    ) -> impl IntoElement {
        let captured = row.get_untracked();
        let identity = captured.identity;
        let generation = captured.generation;
        let disclosure_identity = identity.clone();
        let selected_identity = identity.clone();
        let expanded_key = identity.key.clone();
        let expanded = computed(move || !self.disclosure.get().collapsed.contains(&expanded_key));
        let selected = computed(move || self.selected.get().as_ref() == Some(&selected_identity));
        let state_icon = computed(move || {
            let row = row.get();
            state_label(row.state, row.attention).1
        });
        view()
            .flex_row()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .pl(move || px(space::SM * row.get().depth as f32))
            .child(
                style::row()
                    .flex_none()
                    .w(px(dimension::CONTROL_HEIGHT))
                    .style_when(style::is_touch_layout, |s| {
                        s.w(|| px(style::mobile_touch_target()))
                            .h(|| px(style::mobile_touch_target()))
                    })
                    .px(px(0.0))
                    .justify_center()
                    .role(AccessibilityRole::Button)
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || composing.get())
                    .accessibility_state(move || nsh_core::AccessibilityState {
                        expanded: Some(expanded.get()),
                        ..Default::default()
                    })
                    .label(move || {
                        args(
                            copy,
                            if expanded.get() {
                                crate::i18n::SessionsMessage::SubagentsCollapse
                            } else {
                                crate::i18n::SessionsMessage::SubagentsExpand
                            },
                            &[("name", UiValue::Text(row.get().label))],
                        )
                    })
                    .style_when(move || !row.get().branch, |style| style.hidden())
                    .on_press(move || {
                        if !composing.get_untracked() {
                            self.toggle(&disclosure_identity, generation);
                        }
                    })
                    .child(
                        style::adaptive_icon(
                            "chevron-right",
                            dimension::ICON,
                            dimension::MOBILE_ICON_XS,
                        )
                        .rotate(move || deg(if expanded.get() { 90.0 } else { 0.0 }))
                        .style_when(style::animations_active, |s| {
                            s.transition().duration(FEEDBACK_MS).ease_out()
                        }),
                    ),
            )
            .child(
                crate::style::agent_row()
                    .relative()
                    .flex_col()
                    .items_start()
                    .flex_1()
                    .h(auto())
                    .style_when(style::is_touch_layout, |s| {
                        s.min_h(px(dimension::MOBILE_ROW_TALL_HEIGHT))
                    })
                    .min_w(px(0.0))
                    .px(px(AGENT_ROW_INSET_X))
                    .py(px(space::SM))
                    .gap(px(AGENT_TITLE_GAP))
                    .style_when(style::is_mobile_layout, |s| {
                        s.px(px(space::MOBILE_ROW_INSET_X))
                            .py(px(space::MOBILE_ROW_INSET_Y))
                            .gap(px(space::MOBILE_ROW_TEXT_GAP))
                    })
                    .style_when(
                        move || selected.get(),
                        |s| {
                            s.shadow(style::selected_row_shadows())
                                .style_when(dark, |s| {
                                    s.shadow(style::selected_row_shadows_for(true))
                                })
                        },
                    )
                    .role(AccessibilityRole::Button)
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || composing.get())
                    .accessibility_state(move || nsh_core::AccessibilityState {
                        selected: selected.get(),
                        ..Default::default()
                    })
                    .label(move || row.get().accessibility_label(copy))
                    .hint(move || row.get().facts)
                    .on_press(move || {
                        if !composing.get_untracked() {
                            self.select(&identity, generation);
                        }
                    })
                    .child(
                        view()
                            .absolute()
                            .left(px(2.0))
                            .top(px(7.0))
                            .bottom(px(7.0))
                            .w(px(dimension::SELECTED_MARK))
                            .rounded(px(dimension::SELECTED_MARK))
                            .bg(move || {
                                if selected.get() {
                                    style::color(ColorRole::Accent).into()
                                } else {
                                    AdaptiveColor::TRANSPARENT
                                }
                            }),
                    )
                    .child(
                        text(move || row.get().label)
                            .modern_type(AGENT_TITLE)
                            .style_when(style::is_touch_layout, |s| {
                                s.modern_type(typography::MOBILE_UI)
                            })
                            .font_weight(MEDIUM)
                            .style_when(move || selected.get(), |s| s.font_weight(SELECTED_ROW))
                            .text_color(style::color(ColorRole::Text)),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .modern_type(AGENT_META)
                            .style_when(style::is_touch_layout, |s| {
                                s.modern_type(typography::MOBILE_META)
                            })
                            .text_color(style::color(ColorRole::Muted))
                            .child(dynamic(move || {
                                let row = row.get();
                                style::adaptive_icon(
                                    state_icon.get(),
                                    AGENT_STEP_ICON,
                                    dimension::MOBILE_ICON_SM,
                                )
                                .style_when(
                                    move || {
                                        row.state == SubagentState::Running
                                            && !row.attention
                                            && style::animations_active()
                                    },
                                    |s| s.animate_spin(),
                                )
                                .text_color(style::color(state_tone(row.state, row.attention)))
                            }))
                            .child(text(move || {
                                let row = row.get();
                                let mut status = tr(copy, state_label(row.state, row.attention).0);
                                if let Some(freshness) = freshness_label(row.freshness) {
                                    status.push_str(" · ");
                                    status.push_str(&tr(copy, freshness));
                                }
                                status
                            })),
                    ),
            )
    }

    fn observation_notes(self, composing: Memo<bool>, copy: SubagentsCopy) -> impl IntoElement {
        let expanded = signal(false);
        view()
            .flex_col()
            .min_w(px(0.0))
            .px(px(AGENT_LIST_INSET_X))
            .child(
                ui_kit::button::disclosure_view(
                    move || expanded.get(),
                    move || tr(copy, crate::i18n::SessionsMessage::SubagentsObservation),
                    move || {
                        if !composing.get_untracked() {
                            expanded.update(|value| *value = !*value);
                        }
                    },
                )
                .h(auto())
                .style_when(style::is_touch_layout, |s| {
                    s.min_h(px(dimension::MOBILE_TOUCH))
                })
                .py(px(dimension::AGENT_FACT_INSET_Y))
                .modern_type(AGENT_META)
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || composing.get()),
            )
            .child(
                text(move || status(copy, self.source.get().as_ref()))
                    .modern_type(AGENT_META)
                    .text_color(style::color(ColorRole::Muted))
                    .style_when(move || !expanded.get(), |style| style.hidden()),
            )
    }
}

fn state_tone(state: SubagentState, attention: bool) -> ColorRole {
    if attention || matches!(state, SubagentState::Failed | SubagentState::Rejected) {
        return ColorRole::Danger;
    }
    match state {
        SubagentState::Running | SubagentState::Queued => ColorRole::Link,
        SubagentState::Complete => ColorRole::Success,
        SubagentState::Partial | SubagentState::Paused | SubagentState::Stopped => {
            ColorRole::Warning
        }
        SubagentState::Failed | SubagentState::Rejected => ColorRole::Danger,
    }
}

fn freshness_label(
    freshness: Option<ObservationFreshness>,
) -> Option<crate::i18n::SessionsMessage> {
    match freshness {
        Some(ObservationFreshness::Disconnected) => {
            Some(crate::i18n::SessionsMessage::SubagentsDisconnected)
        }
        Some(ObservationFreshness::LastKnown) => {
            Some(crate::i18n::SessionsMessage::SubagentsLastKnown)
        }
        _ => None,
    }
}

// Narrow availability facts stay above the collapsible technical metadata.
// Do not advertise a healthy empty inventory when observation is unavailable.
fn availability(source: Option<&Source>) -> Vec<crate::i18n::SessionsMessage> {
    let Some(source) = source else {
        return vec![crate::i18n::SessionsMessage::SubagentsOwnerUnavailable];
    };
    let view = &source.view;
    let mut states = Vec::new();
    if !source.connected || !view.connected {
        states.push(crate::i18n::SessionsMessage::SubagentsDisconnected);
    }
    if view.observed.is_none() {
        states.push(crate::i18n::SessionsMessage::SubagentsSnapshotUnavailable);
    }
    if view.status_uncertain {
        states.push(crate::i18n::SessionsMessage::SubagentsStale);
    }
    if view.protocol_error.is_some() {
        states.push(crate::i18n::SessionsMessage::SubagentsProtocolUnavailable);
    }
    if view.history_error.is_some()
        || view
            .observed
            .as_ref()
            .is_some_and(|snapshot| snapshot.history_error.is_some())
    {
        states.push(crate::i18n::SessionsMessage::SubagentsHistoryUnavailable);
    }
    if view
        .observed
        .as_ref()
        .is_some_and(|snapshot| !snapshot.coverage.complete)
    {
        states.push(crate::i18n::SessionsMessage::SubagentsPartialCoverage);
    }
    states
}

fn status(copy: SubagentsCopy, source: Option<&Source>) -> String {
    let Some(source) = source else {
        return tr(
            copy,
            crate::i18n::SessionsMessage::SubagentsOwnerUnavailable,
        );
    };
    let view = &source.view;
    let mut facts = Vec::new();
    if !source.connected || !view.connected {
        facts.push(tr(
            copy,
            crate::i18n::SessionsMessage::SubagentsDisconnected,
        ));
    }
    match view.observed.as_deref() {
        None => facts.push(tr(
            copy,
            crate::i18n::SessionsMessage::SubagentsSnapshotUnavailable,
        )),
        Some(snapshot) => {
            if !snapshot.coverage.complete {
                facts.push(tr(
                    copy,
                    crate::i18n::SessionsMessage::SubagentsPartialCoverage,
                ));
            }
            facts.push(args(
                copy,
                crate::i18n::SessionsMessage::SubagentsObservationSummary,
                &[
                    ("id", UiValue::Text(snapshot.revision.to_string())),
                    ("kind", UiValue::Text(snapshot.coverage.modes.join(", "))),
                    (
                        "reason",
                        UiValue::Text(snapshot.coverage.limitations.join("; ")),
                    ),
                ],
            ));
            facts.push(args(
                copy,
                crate::i18n::SessionsMessage::SubagentsObservationOmitted,
                &[
                    ("runs", UiValue::Unsigned(snapshot.omitted.roots)),
                    ("children", UiValue::Unsigned(snapshot.omitted.nodes)),
                    ("count", UiValue::Unsigned(snapshot.omitted.history)),
                    ("number", UiValue::Unsigned(snapshot.active_executions)),
                ],
            ));
            if let Some(error) = &snapshot.history_error {
                facts.push(format!(
                    "{}\n{error}",
                    tr(
                        copy,
                        crate::i18n::SessionsMessage::SubagentsHistoryUnavailable
                    )
                ));
            }
        }
    }
    if let Some(inventory) = &view.inventory {
        facts.push(args(
            copy,
            crate::i18n::SessionsMessage::SubagentsOmitted,
            &[
                ("runs", UiValue::Unsigned(inventory.omitted.runs)),
                ("children", UiValue::Unsigned(inventory.omitted.children)),
            ],
        ));
        if inventory.omitted.byte_limit_exceeded {
            facts.push(tr(copy, crate::i18n::SessionsMessage::SubagentsTruncated));
        }
    }
    if view.status_uncertain {
        facts.push(tr(copy, crate::i18n::SessionsMessage::SubagentsStale));
    }
    if let Some(error) = &view.protocol_error {
        facts.push(args(
            copy,
            crate::i18n::SessionsMessage::SubagentsUnavailable,
            &[("reason", UiValue::Text(error.clone()))],
        ));
    }
    if let Some(error) = &view.history_error {
        facts.push(format!(
            "{}\n{error}",
            tr(
                copy,
                crate::i18n::SessionsMessage::SubagentsHistoryUnavailable
            )
        ));
    }
    facts.join("\n")
}

pub(super) fn kind_label(kind: SubagentNodeKind) -> crate::i18n::SessionsMessage {
    match kind {
        SubagentNodeKind::Subagent => crate::i18n::SessionsMessage::SubagentsKindSubagent,
        SubagentNodeKind::Workflow => crate::i18n::SessionsMessage::SubagentsKindWorkflow,
        SubagentNodeKind::Step => crate::i18n::SessionsMessage::SubagentsKindStep,
        SubagentNodeKind::HostStep => crate::i18n::SessionsMessage::SubagentsKindHost,
    }
}

pub(super) fn state_label(
    state: SubagentState,
    attention: bool,
) -> (crate::i18n::SessionsMessage, &'static str) {
    if attention {
        return (
            crate::i18n::SessionsMessage::SubagentsNeedsAttention,
            "triangle-alert",
        );
    }
    match state {
        SubagentState::Queued => (crate::i18n::SessionsMessage::SubagentsQueued, "clock"),
        SubagentState::Running => (
            crate::i18n::SessionsMessage::SubagentsRunning,
            "loader-circle",
        ),
        SubagentState::Complete => (
            crate::i18n::SessionsMessage::SubagentsComplete,
            "circle-check",
        ),
        SubagentState::Failed => (crate::i18n::SessionsMessage::SubagentsFailed, "circle-x"),
        SubagentState::Partial => (
            crate::i18n::SessionsMessage::SubagentsPartial,
            "triangle-alert",
        ),
        SubagentState::Paused => (crate::i18n::SessionsMessage::SubagentsPaused, "pause"),
        SubagentState::Stopped => (crate::i18n::SessionsMessage::SubagentsStopped, "square"),
        SubagentState::Rejected => (crate::i18n::SessionsMessage::SubagentsRejected, "circle-x"),
    }
}

/// Localized pane; the client supplies its resolved reactive window locale.
pub fn subagents_panel_localized(
    source: Memo<Option<Source>>,
    visible: Memo<bool>,
    composing: Memo<bool>,
    inspect: Inspect,
    copy: SubagentsCopy,
) -> impl IntoElement {
    let panel = Panel::bind(source, copy);
    // The App's inspector card owns geometry, surface and the segment heading.
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .style_when(move || !visible.get(), |s| s.hidden())
        .child(panel.element(composing, inspect, copy))
}

#[cfg(test)]
mod tests {
    //! Headless view checks; canonical child reading remains covered by its owner.
    use crate::subagents::{
        evidence::ChildEvidence,
        view_model::{InspectionScope, InspectionView},
    };
    mod scope_callbacks {
        //! Migrated scope-callback regression: real mounted Press handlers and queued
        //! callbacks must name the current selection, not the first mounted session.
        use super::*;

        type CapturedCallback = (Panel, Identity, u64);
        thread_local! {
            static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
        }

        #[component]
        fn ScopeFixture() -> impl IntoElement {
            let source = signal(None::<Source>);
            let copy = signal_with(
                Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
                SignalEquals::Never,
            )
            .read_only();
            SOURCE.with(|slot| *slot.borrow_mut() = Some(source));
            let panel = Panel::bind(computed(move || source.get()), copy);
            PANEL.with(|slot| *slot.borrow_mut() = Some(panel));
            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(button().accessibility_label("Fixture step").on_press(|| {
                    STEP.with(|slot| {
                        let step = slot.borrow_mut().take();
                        if let Some(step) = step {
                            step();
                        }
                    });
                }))
                .child(panel.element(
                    computed(|| false),
                    Rc::new(|request, intent| {
                        INTENTS.with(|slot| slot.borrow_mut().push((request, intent)));
                        Ok(())
                    }),
                    copy,
                ))
        }

        fn mounted() -> Mounted {
            INTENTS.with(|slot| slot.borrow_mut().clear());
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(800.0), Points(700.0)),
            );
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<ScopeFixture>(|| ()));
            let mut ui = Mounted {
                core,
                labels: HashMap::new(),
                texts: HashMap::new(),
                states: HashMap::new(),
            };
            ui.commit();
            ui
        }

        fn capture(ui: &mut Mounted) -> CapturedCallback {
            let result = Rc::new(RefCell::new(None));
            let output = result.clone();
            ui.update(move || {
                let panel = PANEL.with(|slot| slot.borrow().unwrap());
                let row = panel.rows.get().into_iter().find(|row| row.branch).unwrap();
                *output.borrow_mut() = Some((panel, row.identity, row.generation));
            });
            result.take().unwrap()
        }

        fn assert_working_branch(ui: &mut Mounted) -> NodeId {
            let id = ui.target("Collapse Workflow");
            assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
            ui.press("Collapse Workflow");
            assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
            ui.press("Expand Workflow");
            assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
            assert_eq!(ui.target("Collapse Workflow"), id);
            id
        }

        fn reject_old(ui: &mut Mounted, node: NodeId, old: CapturedCallback) {
            assert!(
                !ui.core
                    .component_event(node, EventKind::Press, &EventPayload::None)
            );
            ui.update(move || {
                let (panel, identity, generation) = old;
                panel.toggle(&identity, generation);
                panel.select(&identity, generation);
                assert!(panel.disclosure.get().collapsed.is_empty());
                assert_ne!(panel.selected.get().as_ref(), Some(&identity));
            });
            assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
        }

        #[test]
        fn new_scope_callbacks_work_after_initial_selection_navigation_and_return() {
            let mut ui = mounted();
            assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
            ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
            let first_a = assert_working_branch(&mut ui);
            let queued_a = capture(&mut ui);
            ui.update(|| {
                change_source(|source| source.scope.session.session = SessionId::new("B"))
            });
            let b = assert_working_branch(&mut ui);
            assert_ne!(first_a, b);
            reject_old(&mut ui, first_a, queued_a.clone());
            let queued_b = capture(&mut ui);
            ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
            let returned_a = assert_working_branch(&mut ui);
            assert_ne!(returned_a, first_a);
            assert_ne!(returned_a, b);
            reject_old(&mut ui, b, queued_b);
            reject_old(&mut ui, first_a, queued_a);
            assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
        }

        #[test]
        fn epoch_and_incarnation_replacements_reject_old_callbacks_but_revision_retains_disclosure()
        {
            let mut ui = mounted();
            ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
            let mut prior = assert_working_branch(&mut ui);
            for incarnation in [false, true] {
                let queued = capture(&mut ui);
                ui.update(move || {
                    change_source(|source| {
                        if incarnation {
                            source.scope.incarnation = Some(99);
                        } else {
                            source.scope.service.as_mut().unwrap().epoch += 1;
                        }
                    })
                });
                let current = assert_working_branch(&mut ui);
                assert_ne!(current, prior);
                reject_old(&mut ui, prior, queued);
                prior = current;
            }
            ui.press("Collapse Workflow");
            assert_eq!(ui.target("Expand Workflow"), prior);
            ui.update(|| {
                change_source(|source| {
                    Arc::make_mut(source.view.observed.as_mut().unwrap()).revision += 1;
                })
            });
            assert_eq!(ui.target("Expand Workflow"), prior);
            assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
            ui.press("Expand Workflow");
            assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
            assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
        }
    }
    use std::{cell::RefCell, collections::HashMap, sync::Arc};

    use morino_api::identity::{BackendId, RuntimeLease, WorkspaceKey};
    use morino_domain::{SessionId, workspace::WorkspaceId};
    use nsh_base::button;
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, element::Root,
    };

    use super::*;

    type Step = Box<dyn FnOnce()>;
    thread_local! {
        static SOURCE: RefCell<Option<Signal<Option<Source>>>> = const { RefCell::new(None) };
        static COMPOSING: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
        static COPY: RefCell<Option<Signal<Rc<RefCell<I18n>>>>> = const { RefCell::new(None) };
        static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
        static INTENTS: RefCell<Vec<(u64, InspectionIntent)>> = const { RefCell::new(Vec::new()) };
    }

    fn source() -> Source {
        let backend = BackendId::parse("test").unwrap();
        let session = SessionKey {
            workspace: WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse("test").unwrap(),
            },
            session: SessionId("owner".into()),
        };
        let service = ServiceId { backend, epoch: 1 };
        let target = serde_json::json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"child","epoch":"epoch"});
        let inventory = serde_json::from_value(serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "observationCompanion":{"version":1,"ownerSessionUuid":"owner","epoch":"epoch"},
        "omitted":{"runs":2,"children":1,"byteLimitExceeded":false},
        "runs":[{"id":"workflow","kind":"workflow","label":"Workflow","state":"running","children":[
            {"id":"child","kind":"step","label":"Child","state":"running","observationTarget":target}]}]
    })).unwrap();
        let observed = serde_json::from_value(serde_json::json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "inventoryMode":"full-tree-companion","coverage":{"complete":false,"modes":[],"limitations":[]},
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"child"},
            "kind":"agent","label":"Child","state":"running","freshness":"live"}]
    })).unwrap();
        Source {
            scope: Scope {
                request: 7,
                runtime: Some(3),
                service: Some(service.clone()),
                session: session.clone(),
                incarnation: Some(5),
            },
            connected: true,
            view: SubagentsView {
                connected: true,
                inventory: Some(Arc::new(inventory)),
                observed: Some(Arc::new(observed)),
                inspection: InspectionView {
                    enabled: true,
                    generation: 11,
                    scope: Some(InspectionScope {
                        connection: 7,
                        lease: RuntimeLease {
                            service,
                            session,
                            generation: 3,
                        },
                        incarnation: 5,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            },
        }
    }

    #[component]
    fn Fixture() -> impl IntoElement {
        let source = signal(Some(source()));
        let composing = signal(false);
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        );
        SOURCE.with(|slot| *slot.borrow_mut() = Some(source));
        COMPOSING.with(|slot| *slot.borrow_mut() = Some(composing));
        COPY.with(|slot| *slot.borrow_mut() = Some(copy));

        let source = computed(move || source.get());
        let composing = computed(move || composing.get());
        let visible = computed(|| true);
        let inspect: Inspect = Rc::new(|request, intent| {
            INTENTS.with(|slot| slot.borrow_mut().push((request, intent)));
            Ok(())
        });

        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(button().accessibility_label("Fixture step").on_press(|| {
                STEP.with(|slot| {
                    if let Some(step) = slot.borrow_mut().take() {
                        step();
                    }
                });
            }))
            .child(subagents_panel_localized(
                source,
                visible,
                composing,
                inspect,
                copy.read_only(),
            ))
    }

    struct Mounted {
        core: Core<ApproxTextEngine>,
        labels: HashMap<NodeId, String>,
        texts: HashMap<NodeId, String>,
        states: HashMap<NodeId, nsh_core::AccessibilityState>,
    }
    impl Mounted {
        fn new() -> Self {
            INTENTS.with(|slot| slot.borrow_mut().clear());
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(800.0), Points(700.0)),
            );
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut result = Self {
                core,
                labels: HashMap::new(),
                texts: HashMap::new(),
                states: HashMap::new(),
            };
            result.commit();
            result
        }
        fn commit(&mut self) {
            if let Some(batch) = self.core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            self.states.insert(id, props.accessibility.state);
                            if let Some(label) = props.accessibility.label {
                                self.labels.insert(id, label.to_string());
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
                        MountItem::Delete { id } => {
                            self.labels.remove(&id);
                            self.texts.remove(&id);
                            self.states.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        }
        fn target(&self, label: &str) -> NodeId {
            *self
                .labels
                .iter()
                .find(|(_, value)| value.as_str() == label)
                .unwrap_or_else(|| panic!("missing label {label}; labels: {:?}", self.labels))
                .0
        }
        fn press(&mut self, label: &str) {
            let target = self.target(label);
            let _ = self
                .core
                .component_event(target, EventKind::Press, &EventPayload::None);
            self.commit();
        }
        fn update(&mut self, step: impl FnOnce() + 'static) {
            STEP.with(|slot| *slot.borrow_mut() = Some(Box::new(step)));
            self.press("Fixture step");
        }
        fn has(&self, value: &str) -> bool {
            self.texts.values().any(|text| text.contains(value))
        }
    }

    fn change_source(change: impl FnOnce(&mut Source)) {
        SOURCE.with(|slot| {
            slot.borrow()
                .unwrap()
                .update(|source| change(source.as_mut().unwrap()))
        });
    }

    #[test]
    fn availability_is_not_hidden_by_the_details_disclosure() {
        let mut ui = Mounted::new();
        let mut i18n = I18n::new(SupportedLocale::EnUs);
        assert_eq!(ui.states[&ui.target("Diagnostics")].expanded, Some(false));
        ui.update(|| change_source(|source| source.connected = false));
        assert!(ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsDisconnected, &[])));
        ui.update(|| {
            change_source(|source| {
                source.connected = true;
                source.view.observed = None;
                source.view.protocol_error = Some("exact protocol detail".into());
                source.view.history_error = Some("exact history detail".into());
            })
        });
        for id in [
            crate::i18n::SessionsMessage::SubagentsSnapshotUnavailable,
            crate::i18n::SessionsMessage::SubagentsProtocolUnavailable,
            crate::i18n::SessionsMessage::SubagentsHistoryUnavailable,
        ] {
            assert!(ui.has(&i18n.tr_ref(id, &[])));
        }
        assert!(!ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsEmptyTitle, &[])));
        ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
        assert!(!ui.has(&i18n.tr_ref(
            crate::i18n::SessionsMessage::SubagentsProtocolUnavailable,
            &[]
        )));
        assert!(!ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsDisconnected, &[])));
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    }

    #[test]
    fn known_healthy_empty_is_distinct_from_unknown_and_failed_observation() {
        assert_eq!(
            availability(None),
            vec![crate::i18n::SessionsMessage::SubagentsOwnerUnavailable]
        );
        let mut known = source();
        Arc::make_mut(known.view.observed.as_mut().unwrap())
            .coverage
            .complete = true;
        assert!(availability(Some(&known)).is_empty());
        known.view.status_uncertain = true;
        assert_eq!(
            availability(Some(&known)),
            vec![crate::i18n::SessionsMessage::SubagentsStale]
        );
        known.view.status_uncertain = false;
        Arc::make_mut(known.view.observed.as_mut().unwrap()).history_error = Some("failure".into());
        assert_eq!(
            availability(Some(&known)),
            vec![crate::i18n::SessionsMessage::SubagentsHistoryUnavailable]
        );
    }

    #[test]
    fn tree_disclosure_and_locale_change_are_view_only() {
        let mut ui = Mounted::new();
        assert!(ui.has("Running"));
        ui.press("Collapse Workflow");
        assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
        ui.press("Expand Workflow");
        assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
        ui.update(|| {
            COPY.with(|slot| {
                slot.borrow()
                    .unwrap()
                    .set(Rc::new(RefCell::new(I18n::new(SupportedLocale::ZhCn))))
            });
        });
        let mut i18n = I18n::new(SupportedLocale::ZhCn);
        assert!(ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsRunning, &[])));
        ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(None)));
        assert!(ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsOwnerUnavailable, &[])));
        assert!(!ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsEmptyTitle, &[])));
    }

    #[test]
    fn explicit_inspection_preserves_exact_custody_and_ime_disconnect_gates() {
        let mut ui = Mounted::new();
        let child = ui
            .labels
            .values()
            .find(|label| label.starts_with("Child ·"))
            .unwrap()
            .clone();
        ui.update(|| COMPOSING.with(|slot| slot.borrow().unwrap().set(true)));
        ui.press(&child);
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
        ui.update(|| COMPOSING.with(|slot| slot.borrow().unwrap().set(false)));
        ui.press(&child);
        let inspect = I18n::new(SupportedLocale::EnUs)
            .tr_ref(crate::i18n::SessionsMessage::SubagentsInspect, &[]);
        ui.update(|| change_source(|source| source.connected = false));
        ui.press(&inspect);
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
        ui.update(|| change_source(|source| source.connected = true));
        ui.press(&inspect);
        INTENTS.with(|slot| {
            let intents = slot.borrow();
            assert_eq!(intents.len(), 1);
            assert_eq!(intents[0].0, 7);
            assert_eq!(intents[0].1.scope.lease.generation, 3);
            assert_eq!(intents[0].1.scope.incarnation, 5);
            assert_eq!(intents[0].1.generation, 11);
            assert_eq!(intents[0].1.target.epoch, "epoch");
        });
        ui.update(|| {
            change_source(|source| {
                let target = INTENTS.with(|slot| slot.borrow()[0].1.target.clone());
                source.view.inspection.target = Some(target);
                source.view.inspection.evidence = Some(Arc::new(ChildEvidence {
                    facts: "exact facts".into(),
                    task: "exact task".into(),
                    transcript: "bounded transcript".into(),
                    output: "exact output".into(),
                    source: "界".repeat(16_385),
                }));
            })
        });
        assert!(ui.has("exact facts"));
        let mut i18n = I18n::new(SupportedLocale::EnUs);
        ui.press(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsTask, &[]));
        assert!(ui.has("exact task"));
        ui.press(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsOutput, &[]));
        assert!(ui.has("exact output"));
        ui.press(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsRaw, &[]));
        assert!(ui.has(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsDisplayTruncated, &[])));
        let raw = ui.texts.values().find(|text| text.contains('界')).unwrap();
        assert_eq!(raw.chars().filter(|c| *c == '界').count(), 16_384);
        ui.press(&i18n.tr_ref(crate::i18n::SessionsMessage::SubagentsRefresh, &[]));
        assert_eq!(INTENTS.with(|slot| slot.borrow().len()), 2);
        ui.update(|| change_source(|source| source.scope.request += 1));
        assert!(ui.states[&ui.target(&inspect)].disabled);
        ui.press(&inspect);
        assert_eq!(INTENTS.with(|slot| slot.borrow().len()), 2);
        assert!(!ui.has("exact facts"));
    }

    #[test]
    fn compact_disclosures_and_selected_identity_are_retained_without_replay() {
        let mut ui = Mounted::new();
        let workflow = ui.target("Workflow · Workflow · Running");
        let disclosure = ui.target("Collapse Workflow");
        let notes = ui.target("Diagnostics");
        assert_eq!(ui.states[&disclosure].expanded, Some(true));
        assert_eq!(ui.states[&notes].expanded, Some(false));
        ui.press("Workflow · Workflow · Running");
        assert!(ui.states[&workflow].selected);
        ui.press("Collapse Workflow");
        assert_eq!(ui.target("Expand Workflow"), disclosure);
        assert_eq!(ui.states[&disclosure].expanded, Some(false));
        assert_eq!(ui.target("Workflow · Workflow · Running"), workflow);
        ui.press("Expand Workflow");
        ui.press("Diagnostics");
        assert_eq!(ui.target("Diagnostics"), notes);
        assert_eq!(ui.states[&notes].expanded, Some(true));
        ui.update(|| {
            change_source(|source| {
                let inventory = Arc::make_mut(source.view.inventory.as_mut().unwrap());
                inventory.runs[0].label = "Renamed workflow".into();
                inventory.runs[0].state = SubagentState::Complete;
            });
        });
        assert_eq!(
            ui.target("Renamed workflow · Workflow · Complete"),
            workflow
        );
        assert!(ui.states[&workflow].selected);
        assert_eq!(ui.target("Collapse Renamed workflow"), disclosure);
        ui.update(|| COMPOSING.with(|slot| slot.borrow().unwrap().set(true)));
        assert!(ui.states[&workflow].disabled);
        assert!(ui.states[&disclosure].disabled);
        ui.press("Collapse Renamed workflow");
        assert_eq!(ui.states[&disclosure].expanded, Some(true));
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    }

    #[test]
    fn inspector_uses_actual_steps_and_typed_bilingual_missing_facts() {
        let mut ui = Mounted::new();
        ui.press("Workflow · Workflow · Running");
        assert!(ui.labels.values().any(|label| label == "Child · Running"));
        let progress = ui.target("Child · Running");
        ui.update(|| {
            change_source(|source| {
                Arc::make_mut(source.view.inventory.as_mut().unwrap()).runs[0].children[0].state =
                    SubagentState::Failed;
            });
        });
        assert_eq!(ui.target("Child · Failed"), progress);
        for label in [
            "Role",
            "From",
            "Model",
            "Provider",
            "Thinking (recorded)",
            "Context usage",
            "Task progress",
        ] {
            assert!(ui.has(label), "missing {label}");
        }
        assert!(ui.has("No data available"));
        assert!(
            !ui.labels
                .values()
                .any(|label| label.contains("Open Agent") || label == "All")
        );
        ui.press("Child · Step · Failed");
        assert!(ui.has("pi-subagents"));
        assert!(ui.has("No reported steps."));
        let role = ui
            .texts
            .iter()
            .find(|(_, text)| text.as_str() == "Role")
            .map(|(id, _)| *id)
            .unwrap();
        ui.update(|| {
            COPY.with(|slot| {
                slot.borrow()
                    .unwrap()
                    .set(Rc::new(RefCell::new(I18n::new(SupportedLocale::ZhCn))))
            });
        });
        assert_eq!(ui.texts[&role], "角色");
        assert!(ui.has("暂无数据"));
        assert!(ui.has("暂无已报告的步骤。"));
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    }

    #[test]
    fn rotated_epoch_replaces_target_and_withdraws_inspection_without_replay() {
        let mut ui = Mounted::new();
        let old_child = ui.target("Child · Step · Running");
        ui.press("Child · Step · Running");
        ui.update(|| {
            change_source(|source| {
                let inventory = Arc::make_mut(source.view.inventory.as_mut().unwrap());
                inventory.observation_companion.as_mut().unwrap().epoch = "epoch-2".into();
                inventory.runs[0].children[0]
                    .observation_target
                    .as_mut()
                    .unwrap()
                    .epoch = "epoch-2".into();
                Arc::make_mut(source.view.observed.as_mut().unwrap()).epoch = "epoch-2".into();
            });
        });
        assert_ne!(ui.target("Child · Step · Running"), old_child);
        assert!(!ui.labels.contains_key(&old_child));
        // Resolve the catalog rather than relying on a literal control label.
        let inspect = I18n::new(SupportedLocale::EnUs)
            .tr_ref(crate::i18n::SessionsMessage::SubagentsInspect, &[]);
        assert!(ui.states[&ui.target(&inspect)].disabled);
        ui.press(&inspect);
        assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
        ui.press("Child · Step · Running");
        assert!(!ui.states[&ui.target(&inspect)].disabled);
        ui.press(&inspect);
        INTENTS.with(|slot| {
            let intents = slot.borrow();
            assert_eq!(intents.len(), 1);
            assert_eq!(intents[0].1.target.epoch, "epoch-2");
        });
    }

    #[test]
    fn all_state_and_kind_labels_resolve_in_both_locales() {
        for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
            let mut i18n = I18n::new(locale);
            for state in [
                SubagentState::Queued,
                SubagentState::Running,
                SubagentState::Complete,
                SubagentState::Failed,
                SubagentState::Partial,
                SubagentState::Paused,
                SubagentState::Stopped,
                SubagentState::Rejected,
            ] {
                assert!(!i18n.tr_ref(state_label(state, false).0, &[]).is_empty());
            }
            assert!(
                !i18n
                    .tr_ref(state_label(SubagentState::Running, true).0, &[])
                    .is_empty()
            );
            for kind in [
                SubagentNodeKind::Subagent,
                SubagentNodeKind::Workflow,
                SubagentNodeKind::Step,
                SubagentNodeKind::HostStep,
            ] {
                assert!(!i18n.tr_ref(kind_label(kind), &[]).is_empty());
            }
        }
    }
}
