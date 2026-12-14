//! Selected-session readonly inventory in the Modern auxiliary pane.
//! Shared inventory_rows owns correspondence, nesting, filtering and order.
#[cfg(test)]
mod tests;
use std::{collections::HashSet, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, SessionKey};
use octarium_domain::session::subagents::{
    SubagentNodeKind, SubagentState,
    observation::{ObservationFreshness, ObservationTarget},
};
#[cfg(test)]
use octarium_domain::settings::locale::SupportedLocale;
#[cfg(test)]
use octarium_i18n::I18n;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use super::{
    copy::{SubagentsCopy, args, tr},
    details,
};
use crate::subagents::{
    model::{Row, inventory_rows},
    view_model::{InspectionIntent, SubagentsView},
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
                MessageId::SubagentsReportedElapsed,
                &[(
                    "duration",
                    UiValue::Text(format!("{:.1}", elapsed.as_secs_f64())),
                )],
            ));
        }
        if let Some(updated) = row.updated_at {
            facts.push(args(
                copy,
                MessageId::SubagentsUpdatedAt,
                &[("value", UiValue::Text(updated.to_string()))],
            ));
        }
        if let Some(activity) = row.activity {
            if let Some(state) = activity.state {
                facts.push(args(
                    copy,
                    MessageId::SubagentsActivity,
                    &[("state", UiValue::Text(state))],
                ));
            }
            if let Some(tool) = activity.current_tool {
                facts.push(args(
                    copy,
                    MessageId::SessionToolTitle,
                    &[("name", UiValue::Text(tool))],
                ));
            }
            if let Some(turns) = activity.turn_count {
                facts.push(args(
                    copy,
                    MessageId::SubagentsTurns,
                    &[("count", UiValue::Unsigned(turns))],
                ));
            }
            if let Some(tools) = activity.tool_count {
                facts.push(args(
                    copy,
                    MessageId::SubagentsTools,
                    &[("count", UiValue::Unsigned(tools))],
                ));
            }
            if let Some(time) = activity.last_activity_at {
                facts.push(args(
                    copy,
                    MessageId::SubagentsLastActivity,
                    &[("value", UiValue::Text(time.to_string()))],
                ));
            }
            if let Some(time) = activity.current_tool_started_at {
                facts.push(args(
                    copy,
                    MessageId::SubagentsToolStarted,
                    &[("value", UiValue::Text(time.to_string()))],
                ));
            }
        }
        if let Some(host) = row.host {
            facts.push(args(
                copy,
                MessageId::SubagentsHost,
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
            let mut next = disclosure.get_untracked();
            if next.scope != scope {
                next.scope = scope;
                next.generation = next.generation.wrapping_add(1);
                next.collapsed.clear();
            }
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
            next.collapsed.retain(|key| keys.contains(key));
            if next != disclosure.get_untracked() {
                disclosure.set(next);
            }
        });
        let rows = computed(move || {
            let Some(source) = source.get() else {
                return Vec::new();
            };
            let disclosure = disclosure.get();
            let empty = HashSet::new();
            let collapsed = if disclosure.scope.as_ref() == Some(&source.scope) {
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
            .map(|row| NativeRow::from_shared(copy, &source.scope, disclosure.generation, row))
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
        let disclosure = self.disclosure.get_untracked();
        if source.scope != identity.scope
            || disclosure.scope.as_ref() != Some(&identity.scope)
            || disclosure.generation != generation
        {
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
        self.disclosure.update(|state| {
            if !state.collapsed.remove(&identity.key) {
                state.collapsed.insert(identity.key.clone());
            }
        });
    }

    fn select(&self, identity: &Identity, generation: u64) {
        let Some(source) = self.source.get_untracked() else {
            return;
        };
        let disclosure = self.disclosure.get_untracked();
        if source.scope != identity.scope || disclosure.generation != generation {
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
                tr(copy, MessageId::SubagentsEmptyTitle),
                tr(copy, MessageId::SubagentsEmptyDetail),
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
                .modern_type(typography::AGENT_META)
                .text_color(style::color(ColorRole::Muted))
                .px(px(dimension::AGENT_LIST_INSET_X))
                .py(px(dimension::AGENT_FACT_INSET_Y))
                .style_when(
                    move || availability(self.source.get().as_ref()).is_empty(),
                    |s| s.hidden(),
                ),
            )
            .child(
                octarium_ui_theme::style::quiet_scroll()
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
                                    .px(px(dimension::AGENT_LIST_INSET_X))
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
                                    octarium_ui_component::surface::empty_state(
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
                                MessageId::SubagentsCollapse
                            } else {
                                MessageId::SubagentsExpand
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
                        style::icon("chevron-down")
                            .style_when(move || !expanded.get(), |style| style.hidden()),
                    )
                    .child(
                        style::icon("chevron-right")
                            .style_when(move || expanded.get(), |style| style.hidden()),
                    ),
            )
            .child(
                style::agent_row()
                    .relative()
                    .flex_col()
                    .items_start()
                    .flex_1()
                    .h(auto())
                    .min_w(px(0.0))
                    .px(px(dimension::AGENT_ROW_INSET_X))
                    .py(px(space::SM))
                    .gap(px(dimension::AGENT_TITLE_GAP))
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
                            .modern_type(typography::AGENT_TITLE)
                            .font_weight(style::weight::MEDIUM)
                            .text_color(style::color(ColorRole::Text)),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .modern_type(typography::AGENT_META)
                            .text_color(style::color(ColorRole::Muted))
                            .child(dynamic(move || {
                                style::icon(state_icon.get())
                                    .w(px(dimension::AGENT_STEP_ICON))
                                    .h(px(dimension::AGENT_STEP_ICON))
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
            .px(px(dimension::AGENT_LIST_INSET_X))
            .child(
                octarium_ui_component::button::disclosure_view(
                    move || expanded.get(),
                    move || tr(copy, MessageId::SubagentsObservation),
                    move || {
                        if !composing.get_untracked() {
                            expanded.update(|value| *value = !*value);
                        }
                    },
                )
                .h(auto())
                .py(px(dimension::AGENT_FACT_INSET_Y))
                .modern_type(typography::AGENT_META)
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || composing.get()),
            )
            .child(
                text(move || status(copy, self.source.get().as_ref()))
                    .modern_type(typography::AGENT_META)
                    .text_color(style::color(ColorRole::Muted))
                    .style_when(move || !expanded.get(), |style| style.hidden()),
            )
    }
}

fn freshness_label(freshness: Option<ObservationFreshness>) -> Option<MessageId> {
    match freshness {
        Some(ObservationFreshness::Disconnected) => Some(MessageId::SubagentsDisconnected),
        Some(ObservationFreshness::LastKnown) => Some(MessageId::SubagentsLastKnown),
        _ => None,
    }
}

// Narrow availability facts stay above the collapsible technical metadata.
// Do not advertise a healthy empty inventory when observation is unavailable.
fn availability(source: Option<&Source>) -> Vec<MessageId> {
    let Some(source) = source else {
        return vec![MessageId::SubagentsOwnerUnavailable];
    };
    let view = &source.view;
    let mut states = Vec::new();
    if !source.connected || !view.connected {
        states.push(MessageId::SubagentsDisconnected);
    }
    if view.observed.is_none() {
        states.push(MessageId::SubagentsSnapshotUnavailable);
    }
    if view.status_uncertain {
        states.push(MessageId::SubagentsStale);
    }
    if view.protocol_error.is_some() {
        states.push(MessageId::SubagentsProtocolUnavailable);
    }
    if view.history_error.is_some()
        || view
            .observed
            .as_ref()
            .is_some_and(|snapshot| snapshot.history_error.is_some())
    {
        states.push(MessageId::SubagentsHistoryUnavailable);
    }
    if view
        .observed
        .as_ref()
        .is_some_and(|snapshot| !snapshot.coverage.complete)
    {
        states.push(MessageId::SubagentsPartialCoverage);
    }
    states
}

fn status(copy: SubagentsCopy, source: Option<&Source>) -> String {
    let Some(source) = source else {
        return tr(copy, MessageId::SubagentsOwnerUnavailable);
    };
    let view = &source.view;
    let mut facts = Vec::new();
    if !source.connected || !view.connected {
        facts.push(tr(copy, MessageId::SubagentsDisconnected));
    }
    match view.observed.as_deref() {
        None => facts.push(tr(copy, MessageId::SubagentsSnapshotUnavailable)),
        Some(snapshot) => {
            if !snapshot.coverage.complete {
                facts.push(tr(copy, MessageId::SubagentsPartialCoverage));
            }
            facts.push(args(
                copy,
                MessageId::SubagentsObservationSummary,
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
                MessageId::SubagentsObservationOmitted,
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
                    tr(copy, MessageId::SubagentsHistoryUnavailable)
                ));
            }
        }
    }
    if let Some(inventory) = &view.inventory {
        facts.push(args(
            copy,
            MessageId::SubagentsOmitted,
            &[
                ("runs", UiValue::Unsigned(inventory.omitted.runs)),
                ("children", UiValue::Unsigned(inventory.omitted.children)),
            ],
        ));
        if inventory.omitted.byte_limit_exceeded {
            facts.push(tr(copy, MessageId::SubagentsTruncated));
        }
    }
    if view.status_uncertain {
        facts.push(tr(copy, MessageId::SubagentsStale));
    }
    if let Some(error) = &view.protocol_error {
        facts.push(args(
            copy,
            MessageId::SubagentsUnavailable,
            &[("reason", UiValue::Text(error.clone()))],
        ));
    }
    if let Some(error) = &view.history_error {
        facts.push(format!(
            "{}\n{error}",
            tr(copy, MessageId::SubagentsHistoryUnavailable)
        ));
    }
    facts.join("\n")
}

pub(super) fn kind_label(kind: SubagentNodeKind) -> MessageId {
    match kind {
        SubagentNodeKind::Subagent => MessageId::SubagentsKindSubagent,
        SubagentNodeKind::Workflow => MessageId::SubagentsKindWorkflow,
        SubagentNodeKind::Step => MessageId::SubagentsKindStep,
        SubagentNodeKind::HostStep => MessageId::SubagentsKindHost,
    }
}

pub(super) fn state_label(state: SubagentState, attention: bool) -> (MessageId, &'static str) {
    if attention {
        return (MessageId::SubagentsNeedsAttention, "triangle-alert");
    }
    match state {
        SubagentState::Queued => (MessageId::SubagentsQueued, "clock"),
        SubagentState::Running => (MessageId::SubagentsRunning, "loader-circle"),
        SubagentState::Complete => (MessageId::SubagentsComplete, "circle-check"),
        SubagentState::Failed => (MessageId::SubagentsFailed, "circle-x"),
        SubagentState::Partial => (MessageId::SubagentsPartial, "triangle-alert"),
        SubagentState::Paused => (MessageId::SubagentsPaused, "pause"),
        SubagentState::Stopped => (MessageId::SubagentsStopped, "square"),
        SubagentState::Rejected => (MessageId::SubagentsRejected, "circle-x"),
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
