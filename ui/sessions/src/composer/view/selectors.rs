//! Advertised Model/Thinking in the toolbar, Agent in the composer's reading
//! footer. All three use the same retained settings submission path.
use std::rc::Rc;

use nsh_core::{AccessibilityRole, overlay::Align, prelude::*};
use octarium_api::{
    commands::SettingsIntent,
    snapshots::{SettingAction, SettingChoice, SettingConnection, SettingControl},
};
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::{
    brand::AgentMark,
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};

use super::{Translations, tr};
use crate::{
    composer::state::Composer,
    controller::{AgentTarget, SettingsInput, SettingsSlot, SettingsSubmission},
};

mod search;

use octarium_ui_kit::viewport;
use search::ModelSearch;

type ChoiceGroup = (String, Option<String>, Vec<(usize, ComposerPickerOption)>);
type LeadingSlot = (Rc<dyn Fn() -> bool>, Rc<dyn Fn() -> AnyElement>);

#[derive(Default)]
struct PickerStyle {
    pill: bool,
    leading: Option<LeadingSlot>,
    action: Option<PickerAction>,
}

#[derive(Clone)]
pub struct PickerAction {
    pub label: MessageId,
    pub icon: &'static str,
    pub enabled: Rc<dyn Fn() -> bool>,
    pub select: Rc<dyn Fn()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Agent,
    Model,
    Thinking,
    Options,
}

impl From<Slot> for ComposerPickerKind {
    fn from(slot: Slot) -> Self {
        match slot {
            Slot::Agent => Self::Agent,
            Slot::Model => Self::Model,
            Slot::Thinking => Self::Thinking,
            Slot::Options => Self::Options,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
struct MenuScope {
    target: AgentTarget,
    control: SettingControl,
    slot: Slot,
}

pub(super) fn session_controls(state: Composer, copy: Translations) -> impl IntoElement {
    view()
        .flex_row()
        .flex_wrap()
        .gap(px(space::XS))
        .min_w_0()
        .child(connection_rows(state, copy))
}

/// The Agent selector alone: one small control in the composer's reading footer,
/// beside the app's jump-to-latest control, so neither covers a transcript row.
pub(super) fn agent_selector(state: Composer, copy: Translations) -> impl IntoElement {
    let rows = state.clone();
    each(
        move || {
            rows.current()
                .get()
                .and_then(|row| {
                    Some(MenuScope {
                        target: row.session_settings.target.clone()?,
                        control: row.session_settings.agent.clone()?,
                        slot: Slot::Agent,
                    })
                })
                .into_iter()
                .collect::<Vec<_>>()
        },
        |_| 0_u8,
        move |scope, _| selector(state.clone(), scope, copy, true),
    )
}

/// Model and thinking choices for the current session.
pub(super) fn toolbar(state: Composer, copy: Translations) -> impl IntoElement {
    super::composer_picker_group()
        .child(selector_rows(state.clone(), copy))
        .child(queue_mode_picker(state.clone(), copy))
        .child(secondary_overflow(state, copy))
}

/// Delivery lane for the next active-turn prompt: steering at the next boundary
/// or follow-up after the current turn settles. Only shown when the agent
/// advertises steering and the session is accepting queued input.
fn queue_mode_picker(state: Composer, copy: Translations) -> impl IntoElement {
    let current = state.current();
    let picker_state = state;
    each(
        move || {
            current
                .get()
                .and_then(|row| {
                    if !row.composer.steering {
                        return None;
                    }
                    match row.composer.mode {
                        Some(
                            octarium_api::commands::PromptMode::Steer
                            | octarium_api::commands::PromptMode::FollowUp,
                        ) => Some(
                            row.composer
                                .mode
                                .unwrap_or(octarium_api::commands::PromptMode::FollowUp),
                        ),
                        _ => None,
                    }
                })
                .into_iter()
                .collect::<Vec<_>>()
        },
        |mode| u8::from(*mode == octarium_api::commands::PromptMode::Steer),
        move |mode, _| {
            let search = picker_state.picker_search();
            let inventory_state = picker_state.clone();
            picker_with_options(
                || ComposerPickerKind::QueueMode,
                copy,
                search,
                || false,
                move || {
                    tr(
                        copy,
                        if mode.get() == octarium_api::commands::PromptMode::Steer {
                            MessageId::SessionModeSteer
                        } else {
                            MessageId::SessionModeFollowUp
                        },
                        &[],
                    )
                },
                move || {
                    tr(
                        copy,
                        if mode.get() == octarium_api::commands::PromptMode::Steer {
                            MessageId::SessionModeSteer
                        } else {
                            MessageId::SessionModeFollowUp
                        },
                        &[],
                    )
                },
                move || {
                    let current = mode.get();
                    let select = inventory_state.clone();
                    let option = |choice, label, id: &'static str| {
                        let select = select.clone();
                        ComposerPickerOption {
                            id: id.into(),
                            label: tr(copy, label, &[]),
                            mark: None,
                            description: None,
                            tooltip: None,
                            aria_label: None,
                            group: None,
                            selected: current == choice,
                            enabled: Rc::new(|| true),
                            select: Rc::new(move || select.select_queue_mode(choice)),
                        }
                    };
                    vec![
                        option(
                            octarium_api::commands::PromptMode::Steer,
                            MessageId::SessionModeSteer,
                            "queue-mode-steer",
                        ),
                        option(
                            octarium_api::commands::PromptMode::FollowUp,
                            MessageId::SessionModeFollowUp,
                            "queue-mode-follow-up",
                        ),
                    ]
                },
                PickerStyle::default(),
            )
        },
    )
}

pub(super) fn settings_feedback(state: Composer) -> Memo<String> {
    computed(move || {
        let Some(row) = state.current().get() else {
            return String::new();
        };
        if !row.session_settings.status.is_empty() {
            return row.session_settings.status.clone();
        }
        let mut messages = Vec::new();
        // Admission flags also cover normal in-flight and unsupported controls.
        // Only producer-authored diagnostics are notification evidence.
        if let Some(error) = row
            .session_settings
            .connect
            .as_ref()
            .and_then(|c| c.error.as_ref())
        {
            messages.push(error.clone());
        }
        for control in [
            row.session_settings.model.clone(),
            row.session_settings.thinking.clone(),
        ]
        .into_iter()
        .flatten()
        {
            let message = control.error.unwrap_or_default();
            if !message.is_empty() && !messages.contains(&message) {
                messages.push(message);
            }
        }
        messages.join("\n")
    })
}

fn selector_rows(state: Composer, copy: Translations) -> impl IntoElement {
    let rows = state.clone();
    let density = super::layout::current_density();
    each(
        move || {
            let tight = density.get() == super::layout::ComposerDensity::Tight;
            rows.current()
                .get()
                .map(|row| {
                    let mut slots = Vec::new();
                    if let Some(target) = row.session_settings.target.clone() {
                        let loading = row
                            .session_settings
                            .model
                            .as_ref()
                            .is_some_and(|control| control.loading);
                        if let Some(control) = row.session_settings.model.clone() {
                            slots.push(MenuScope {
                                target: target.clone(),
                                control,
                                slot: Slot::Model,
                            });
                        }
                        if !tight {
                            if let Some(mut control) = row.session_settings.thinking.clone() {
                                control.loading |= loading;
                                slots.push(MenuScope {
                                    target: target.clone(),
                                    control,
                                    slot: Slot::Thinking,
                                });
                            }
                            if let Some(control) = row.session_settings.options.clone() {
                                slots.push(MenuScope {
                                    target,
                                    control,
                                    slot: Slot::Options,
                                });
                            }
                        }
                    }
                    slots
                })
                .unwrap_or_default()
        },
        |scope| match scope.slot {
            Slot::Agent => 0_u8,
            Slot::Model => 1,
            Slot::Thinking => 2,
            Slot::Options => 3,
        },
        move |scope, _| selector(state.clone(), scope, copy, false),
    )
}

fn secondary_overflow(state: Composer, copy: Translations) -> impl IntoElement {
    let density = super::layout::current_density();
    let rows = state.clone();
    let scopes = computed(move || {
        if density.get() != super::layout::ComposerDensity::Tight {
            return Vec::new();
        }
        rows.current()
            .get()
            .map(|row| {
                let mut slots = Vec::new();
                if let Some(target) = row.session_settings.target.clone() {
                    let loading = row
                        .session_settings
                        .model
                        .as_ref()
                        .is_some_and(|control| control.loading);
                    if let Some(mut control) = row.session_settings.thinking.clone() {
                        control.loading |= loading;
                        slots.push((
                            tr(copy, MessageId::WorkspaceDraftThinking, &[]),
                            MenuScope {
                                target: target.clone(),
                                control,
                                slot: Slot::Thinking,
                            },
                        ));
                    }
                    if let Some(control) = row.session_settings.options.clone() {
                        slots.push((
                            tr(copy, MessageId::SettingsTitle, &[]),
                            MenuScope {
                                target,
                                control,
                                slot: Slot::Options,
                            },
                        ));
                    }
                }
                slots
            })
            .unwrap_or_default()
    });
    let open = signal(false);
    let opening = signal(0_u64);
    let any_loading =
        computed(move || scopes.with(|items| items.iter().any(|(_, s)| s.control.loading)));
    when(
        move || !scopes.with(Vec::is_empty),
        move || {
            let state = state.clone();
            view().flex_none().min_w(px(0.0)).child(
                picker_menu_at(|| ComposerPickerKind::Options, Placement::Top, Align::End)
                    .open(move || Some(open.get() && !any_loading.get()))
                    .on_open_change(move |event: &nsh_base::MenuEvent| {
                        if let nsh_base::MenuEvent::OpenChange(value, _) = event {
                            let next = *value && !any_loading.get();
                            if next && !open.get_untracked() {
                                opening.update(|n| *n = n.wrapping_add(1));
                            }
                            open.set(next);
                        }
                    })
                    .trigger(
                        style::menu_trigger()
                            .test_id("composer-narrow-overflow")
                            .w(px(dimension::COMPOSER_ACTION))
                            .h(px(dimension::COMPOSER_ACTION))
                            .min_h(px(dimension::COMPOSER_ACTION))
                            .px(px(0.0))
                            .py(px(0.0))
                            .justify_center()
                            .rounded(px(style::shape::COMPOSER_CONTROL))
                            .text_color(style::color(ColorRole::Muted))
                            .bg(move || {
                                if open.get() {
                                    style::tile_surface()
                                } else {
                                    AdaptiveColor::TRANSPARENT
                                }
                            })
                            .hover(|s| {
                                s.bg(style::wash_surface())
                                    .text_color(style::color(ColorRole::Text))
                            })
                            .accessibility_state(move || AccessibilityState {
                                disabled: any_loading.get(),
                                ..AccessibilityState::default()
                            })
                            .label(move || tr(copy, MessageId::ComposerMoreOptions, &[]))
                            .child(
                                style::icon("ellipsis")
                                    .w(px(dimension::ICON))
                                    .h(px(dimension::ICON)),
                            ),
                    )
                    .child(each(
                        move || vec![opening.get()],
                        |opening| *opening,
                        move |_, _| {
                            let groups = scopes.get();
                            picker_list(true).child(scrolling_rows(
                                view().flex_col().w_full().min_w(px(0.0)).children(
                                    groups.into_iter().map(|(heading, scope)| {
                                        let choices = scope
                                            .control
                                            .choices
                                            .iter()
                                            .map(|choice| {
                                                let command = submission(&scope, choice);
                                                let enabled_state = state.clone();
                                                let enabled_command = command.clone();
                                                let press_state = state.clone();
                                                let advertised = choice.enabled;
                                                let enabled = Rc::new(move || {
                                                    advertised
                                                        && !enabled_state.session_settings_disabled(
                                                            &enabled_command,
                                                        )
                                                });
                                                let select = Rc::new(move || {
                                                    press_state.session_settings(command.clone())
                                                });
                                                (choice.clone(), enabled, select)
                                            })
                                            .collect::<Vec<_>>();
                                        view()
                                            .role(AccessibilityRole::Group)
                                            .label(heading.clone())
                                            .child(
                                                text(heading)
                                                    .modern_type(typography::PICKER_GROUP)
                                                    .text_color(style::color(ColorRole::Quiet))
                                                    .px(px(dimension::PICKER_GROUP_INSET_X))
                                                    .pt(px(dimension::PICKER_GROUP_INSET_TOP))
                                                    .pb(px(dimension::PICKER_GROUP_INSET_BOTTOM)),
                                            )
                                            .children(choices.into_iter().map(
                                                |(choice, enabled, select)| {
                                                    let selected = choice.selected;
                                                    let aria_label = choice
                                                        .aria_label
                                                        .clone()
                                                        .map(SharedString::from);
                                                    picker_row_ref(selected, element_ref())
                                                        .role(Some(
                                                            AccessibilityRole::MenuItemRadio,
                                                        ))
                                                        .accessibility_label(aria_label)
                                                        .checked(Some(selected))
                                                        .disabled(move || !enabled())
                                                        .on_select(move || select())
                                                        .child(
                                                            text(choice.label)
                                                                .min_w(px(0.0))
                                                                .truncate()
                                                                .modern_type(
                                                                    typography::PICKER_OPTION,
                                                                )
                                                                .text_color(style::color(
                                                                    ColorRole::Text,
                                                                )),
                                                        )
                                                },
                                            ))
                                    }),
                                ),
                            ))
                        },
                    )),
            )
        },
    )
}

#[derive(Clone, PartialEq, Eq)]
struct ConnectionScope {
    target: AgentTarget,
    control: SettingConnection,
}
impl ConnectionScope {
    fn submission(&self) -> SettingsSubmission {
        SettingsSubmission {
            target: self.target.clone(),
            input: SettingsInput::Connect(self.control.clone()),
            submission: 0,
        }
    }
}

fn connection_rows(state: Composer, copy: Translations) -> impl IntoElement {
    let rows = state.clone();
    each(
        move || {
            rows.current()
                .get()
                .and_then(|row| {
                    Some(ConnectionScope {
                        target: row.session_settings.target.clone()?,
                        control: row.session_settings.connect.clone()?,
                    })
                })
                .into_iter()
                .collect::<Vec<_>>()
        },
        |scope| {
            let target = &scope.target;
            (
                target.service.clone(),
                target.session.clone(),
                target.incarnation,
                target.generation,
                target.connection,
                target.project.clone(),
            )
        },
        move |scope, _| {
            // Same-key rows retain one session authority while ordinary revisions and
            // advertisements update. Capture the full immutable intent at activation,
            // never retarget a queued intent or infer an action from its label.
            let disabled = state.clone();
            let avail = state.clone();
            let press = state.clone();
            view().gap(px(space::XXS)).child(
                style::row()
                    .accessibility_state(move || AccessibilityState {
                        disabled: scope.get().control.loading,
                        ..AccessibilityState::default()
                    })
                    .role(AccessibilityRole::Button)
                    .w(auto())
                    .px(px(space::MD))
                    .rounded(px(style::shape::SHELF_CARD))
                    .bg(style::wash_surface())
                    .border(px(dimension::BORDER))
                    .border_color(style::line_border())
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(
                                avail.session_settings_unavailable(&scope.get().submission()),
                                1.0,
                            )
                        })
                    })
                    .disabled(move || disabled.session_settings_disabled(&scope.get().submission()))
                    .on_press(move || press.session_settings(scope.get_untracked().submission()))
                    .child(
                        text(move || {
                            let control = scope.get().control;
                            if control.loading {
                                return tr(copy, MessageId::SessionSettingsConnecting, &[]);
                            }
                            match control.action {
                                SettingAction::Settings(SettingsIntent::Retry) => {
                                    tr(copy, MessageId::ComposerRetryConnection, &[])
                                }
                                _ => tr(copy, MessageId::SessionSettingsConnect, &[]),
                            }
                        })
                        .modern_type(typography::UI)
                        .text_color(style::color(ColorRole::Body)),
                    ),
            )
        },
    )
}

fn selector(
    state: Composer,
    scope: ReadSignal<MenuScope>,
    copy: Translations,
    pill: bool,
) -> impl IntoElement {
    let brand = move || {
        scope.with(|scope| {
            scope
                .control
                .choices
                .iter()
                .filter(|choice| choice.selected)
                .find_map(|choice| match &choice.action {
                    SettingAction::Settings(SettingsIntent::SwitchDraftAgent { agent, .. }) => {
                        octarium_ui_kit::brand::agent_mark(agent)
                    }
                    _ => None,
                })
        })
    };
    let style = PickerStyle {
        pill,
        leading: pill.then(|| {
            (
                Rc::new(move || brand().is_some()) as Rc<dyn Fn() -> bool>,
                Rc::new(move || {
                    dynamic(move || {
                        brand().map_or_else(
                            || view().into_element(),
                            |mark| {
                                octarium_ui_kit::brand::composer_mark(mark)
                                    .text_color(style::color(ColorRole::Body))
                                    .into_element()
                            },
                        )
                    })
                    .into_element()
                }) as Rc<dyn Fn() -> AnyElement>,
            )
        }),
        action: None,
    };
    settings_picker_with_style(
        move || scope.get().slot.into(),
        copy,
        state.picker_search(),
        move || scope.get().control.loading,
        || false,
        move || {
            scope.with(|scope| {
                if scope.slot != Slot::Options || !scope.control.value.is_empty() {
                    return scope.control.value.clone();
                }
                let mut selected = scope
                    .control
                    .choices
                    .iter()
                    .filter(|choice| choice.selected);
                match (selected.next(), selected.next()) {
                    (Some(choice), None) => choice.label.clone(),
                    _ => tr(copy, MessageId::SettingsTitle, &[]),
                }
            })
        },
        move || {
            // Capture this opening's target; never retarget a stale row.
            let captured = scope.get();
            captured
                .control
                .choices
                .iter()
                .map(|choice| {
                    let command = submission(&captured, choice);
                    let enabled_state = state.clone();
                    let enabled_command = command.clone();
                    let press_state = state.clone();
                    ComposerPickerOption::setting(
                        choice,
                        move || !enabled_state.session_settings_disabled(&enabled_command),
                        move || press_state.session_settings(command.clone()),
                    )
                })
                .collect()
        },
        style,
    )
}

/// Shared trigger labels and menu presentation; the owner supplies its choices.
pub fn settings_picker(
    kind: ComposerPickerKind,
    copy: Translations,
    search: ComposerPickerSearch,
    loading: impl Fn() -> bool + Copy + 'static,
    unavailable: impl Fn() -> bool + Copy + 'static,
    value: impl Fn() -> String + Copy + 'static,
    inventory: impl Fn() -> Vec<ComposerPickerOption> + 'static,
) -> impl IntoElement {
    settings_picker_with_style(
        move || kind,
        copy,
        search,
        loading,
        unavailable,
        value,
        inventory,
        PickerStyle::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn settings_picker_with_style(
    kind: impl Fn() -> ComposerPickerKind + Copy + 'static,
    copy: Translations,
    search: ComposerPickerSearch,
    loading: impl Fn() -> bool + Copy + 'static,
    unavailable: impl Fn() -> bool + Copy + 'static,
    value: impl Fn() -> String + Copy + 'static,
    inventory: impl Fn() -> Vec<ComposerPickerOption> + 'static,
    picker_style: PickerStyle,
) -> impl IntoElement {
    let displayed = move || {
        if loading() {
            tr(copy, MessageId::ComposerLoadingChoices, &[])
        } else {
            value()
        }
    };
    picker_with_options(
        kind,
        copy,
        search,
        move || loading() || unavailable(),
        move || {
            if loading() {
                return displayed();
            }
            match kind() {
                ComposerPickerKind::Agent => tr(copy, MessageId::SessionAgentSelect, &[]),
                ComposerPickerKind::Model => tr(
                    copy,
                    MessageId::SessionModelSelect,
                    &[("model", UiValue::Text(value()))],
                ),
                ComposerPickerKind::Thinking => tr(
                    copy,
                    MessageId::SessionThinkingSelect,
                    &[("level", UiValue::Text(value()))],
                ),
                ComposerPickerKind::Project
                | ComposerPickerKind::Options
                | ComposerPickerKind::QueueMode => value(),
            }
        },
        displayed,
        inventory,
        picker_style,
    )
}

/// A displayed option and its source-owned, live admission and selection callbacks.
#[derive(Clone)]
pub struct ComposerPickerOption {
    pub id: String,
    pub label: String,
    /// The agent mark this row identifies; model, thinking and project rows carry
    /// none and never reserve its room.
    pub mark: Option<&'static AgentMark>,
    pub description: Option<String>,
    pub tooltip: Option<String>,
    pub aria_label: Option<String>,
    pub group: Option<String>,
    pub selected: bool,
    pub enabled: Rc<dyn Fn() -> bool>,
    pub select: Rc<dyn Fn()>,
}

impl ComposerPickerOption {
    pub fn setting(
        choice: &SettingChoice,
        enabled: impl Fn() -> bool + 'static,
        select: impl Fn() + 'static,
    ) -> Self {
        let advertised = choice.enabled;
        Self {
            id: choice.id.clone(),
            label: choice.label.clone(),
            mark: choice_mark(choice),
            description: choice.description.clone(),
            tooltip: choice.tooltip.clone(),
            aria_label: choice.aria_label.clone(),
            group: choice.group.clone(),
            selected: choice.selected,
            enabled: Rc::new(move || advertised && enabled()),
            select: Rc::new(select),
        }
    }
}

/// The mark an advertised agent choice carries. Only the agent slot names a
/// product key; every other choice keeps a bare label.
fn choice_mark(choice: &SettingChoice) -> Option<&'static AgentMark> {
    match &choice.action {
        SettingAction::Settings(SettingsIntent::SwitchDraftAgent { agent, .. }) => {
            octarium_ui_kit::brand::agent_mark(agent)
        }
        _ => None,
    }
}

impl PartialEq for ComposerPickerOption {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.label == other.label
            && self.mark.map(|mark| mark.key) == other.mark.map(|mark| mark.key)
            && self.description == other.description
            && self.tooltip == other.tooltip
            && self.aria_label == other.aria_label
            && self.group == other.group
            && self.selected == other.selected
            && Rc::ptr_eq(&self.enabled, &other.enabled)
            && Rc::ptr_eq(&self.select, &other.select)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ComposerPickerKind {
    Project,
    Agent,
    Model,
    Thinking,
    Options,
    QueueMode,
}

pub use crate::composer::state::PickerSearch as ComposerPickerSearch;

/// The session and workspace draft share the same trigger, popup, rows and search UI.
pub fn composer_picker(
    kind: impl Fn() -> ComposerPickerKind + Copy + 'static,
    copy: Translations,
    picker_search: ComposerPickerSearch,
    loading: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
    inventory: impl Fn() -> Vec<ComposerPickerOption> + 'static,
) -> impl IntoElement {
    picker_with_options(
        kind,
        copy,
        picker_search,
        loading,
        label,
        value,
        inventory,
        PickerStyle::default(),
    )
}

/// Pill-styled picker trigger used on the workspace draft page so an optional
/// leading icon shares the full pill hover, active and press target.
#[allow(clippy::too_many_arguments)]
pub fn composer_pill_picker(
    kind: impl Fn() -> ComposerPickerKind + Copy + 'static,
    copy: Translations,
    picker_search: ComposerPickerSearch,
    loading: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
    inventory: impl Fn() -> Vec<ComposerPickerOption> + 'static,
    leading_visible: impl Fn() -> bool + 'static,
    leading: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    picker_with_options(
        kind,
        copy,
        picker_search,
        loading,
        label,
        value,
        inventory,
        PickerStyle {
            pill: true,
            leading: Some((Rc::new(leading_visible), Rc::new(leading))),
            action: None,
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub fn draft_target_picker(
    kind: ComposerPickerKind,
    copy: Translations,
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
    inventory: impl Fn() -> Vec<ComposerPickerOption> + 'static,
    leading: impl Fn() -> AnyElement + 'static,
    action: PickerAction,
) -> impl IntoElement {
    picker_with_options(
        move || kind,
        copy,
        ComposerPickerSearch::new(),
        || false,
        label,
        value,
        inventory,
        PickerStyle {
            pill: true,
            leading: Some((Rc::new(|| true), Rc::new(leading))),
            action: Some(action),
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn picker_with_options(
    kind: impl Fn() -> ComposerPickerKind + Copy + 'static,
    copy: Translations,
    picker_search: ComposerPickerSearch,
    loading: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
    inventory: impl Fn() -> Vec<ComposerPickerOption> + 'static,
    picker_style: PickerStyle,
) -> impl IntoElement {
    let PickerStyle {
        pill,
        leading,
        action,
    } = picker_style;
    let project = move || kind() == ComposerPickerKind::Project;
    let thinking = move || kind() == ComposerPickerKind::Thinking;
    let model = move || kind() == ComposerPickerKind::Model;
    let queue_mode = move || kind() == ComposerPickerKind::QueueMode;
    let options = move || kind() == ComposerPickerKind::Options;
    let density = super::layout::current_density();
    let compact_options =
        move || !pill && options() && density.get() != super::layout::ComposerDensity::Standard;
    let tight = move || !pill && density.get() == super::layout::ComposerDensity::Tight;
    let open = signal(false);
    let opening = signal(0_u64);
    let trigger = style::menu_trigger()
        .text_color(move || {
            style::color(if model() || queue_mode() || pill {
                ColorRole::Text
            } else {
                ColorRole::Muted
            })
        })
        .h(px(dimension::COMPOSER_ACTION))
        .accessibility_state(move || AccessibilityState {
            disabled: loading(),
            ..AccessibilityState::default()
        })
        .label(label)
        .w(auto())
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .min_h(px(dimension::COMPOSER_ACTION))
        .px(px(dimension::COMPOSER_PICKER_INSET_X))
        .py(px(dimension::COMPOSER_PICKER_INSET_Y))
        .gap(px(dimension::COMPOSER_PICKER_GAP));
    let trigger = if pill {
        trigger
            .px(px(dimension::COMPOSER_PICKER_INSET_X + 2.0))
            .rounded_full()
            .border(px(dimension::BORDER))
            .border_color(style::line_border())
            .bg(move || {
                if open.get() {
                    style::tile_surface()
                } else {
                    style::wash_surface()
                }
            })
            .hover(|s| {
                s.bg(style::tile_surface())
                    .text_color(style::color(ColorRole::Text))
            })
    } else {
        trigger
            .rounded(px(style::shape::COMPOSER_CONTROL))
            .bg(move || {
                if open.get() {
                    style::tile_surface()
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            })
            .hover(|s| {
                s.bg(style::wash_surface())
                    .text_color(style::color(ColorRole::Text))
            })
            .style_when(
                move || density.get() != super::layout::ComposerDensity::Standard && !options(),
                |s| s.px(px(dimension::COMPOSER_PICKER_COMPACT_INSET_X)),
            )
            .style_when(tight, |s| s.gap(px(space::XXS)))
            .style_when(compact_options, |s| {
                s.w(px(dimension::COMPOSER_ACTION))
                    .px(px(0.0))
                    .justify_center()
            })
    };
    let has_leading = leading.is_some();
    let trigger = if let Some((leading_visible, leading)) = leading {
        trigger.child(when(move || leading_visible(), move || leading()))
    } else {
        trigger
    };
    view()
        .min_w(px(0.0))
        .max_w(percentage(1.0))
        .gap(px(space::XXS))
        .child(
            picker_menu_at(
                kind,
                if pill {
                    Placement::Bottom
                } else {
                    Placement::Top
                },
                Align::Start,
            )
                .open(move || Some(open.get() && !loading()))
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(value, _) = event {
                        let next = *value && !loading();
                        if next && !open.get_untracked() {
                            picker_search.clear();
                            opening.update(|n| *n = n.wrapping_add(1));
                        }
                        open.set(next);
                    }
                })
                .trigger(
                    trigger
                        .child(when(
                            move || project() && !has_leading,
                            || {
                                style::icon("folder")
                                    .w(px(dimension::COMPOSER_THINKING_ICON))
                                    .h(px(dimension::COMPOSER_THINKING_ICON))
                                    .text_color(style::color(ColorRole::Muted))
                            },
                        ))
                        .child(when(thinking, || {
                            style::icon("brain")
                                .w(px(dimension::COMPOSER_THINKING_ICON))
                                .h(px(dimension::COMPOSER_THINKING_ICON))
                                .text_color(style::color(ColorRole::Muted))
                        }))
                        .child(when(compact_options, || {
                            style::icon("settings-2")
                                .w(px(dimension::COMPOSER_THINKING_ICON))
                                .h(px(dimension::COMPOSER_THINKING_ICON))
                                .text_color(style::color(ColorRole::Muted))
                        }))
                        .child(
                            text(move || {
                                let display = value();
                                if model() && !loading() {
                                    model_trigger_display(&display)
                                } else {
                                    display
                                }
                            })
                            .min_w(px(0.0))
                            .number_of_lines(1u32)
                            .truncate()
                            .modern_type(typography::COMPOSER_PICKER)
                            .font_weight(style::weight::SELECTED_ROW)
                            .text_color(move || {
                                style::color(if model() || queue_mode() || pill {
                                    ColorRole::Text
                                } else {
                                    ColorRole::Muted
                                })
                            })
                            .style_when(compact_options, |s| s.hidden()),
                        )
                        .child(
                            style::icon("chevron-down")
                                .style_when(
                                    move || loading() || tight() || compact_options(),
                                    |s| s.hidden(),
                                )
                                .w(px(dimension::COMPOSER_PICKER_ICON))
                                .h(px(dimension::COMPOSER_PICKER_ICON))
                                .text_color(style::color(ColorRole::Quiet)),
                        ),
                )
                .child(each(
                    move || vec![opening.get()],
                    |opening| *opening,
                    // Keep the current results visible for the exit, but recapture
                    // the inventory and reset search on every accepted reopen.
                    move |_, _| {
                        let active = move || open.get() && !loading();
                        let search =
                            (model() || project()).then(|| ModelSearch::new(picker_search, active));
                        let filter = search.as_ref().map(|_| picker_search);
                        let thinking_footer = thinking();
                        let choices = inventory();
                        // Keep original order and IDs when filtering advertisements.
                        let mut groups: Vec<ChoiceGroup> = Vec::new();
                        for (order, choice) in choices.iter().enumerate() {
                            if let Some((_, group, choices)) = groups.last_mut()
                                && group == &choice.group
                            {
                                choices.push((order, choice.clone()));
                            } else {
                                groups.push((
                                    choice.id.clone(),
                                    choice.group.clone(),
                                    vec![(order, choice.clone())],
                                ));
                            }
                        }
                        let row_search = search.clone();
                        let empty_search = filter;
                        let empty_choices = choices.clone();
                        let mut list = picker_list(!thinking_footer);
                        if let Some(search) = &search {
                            list = list.child(search.input(
                                copy,
                                if project() {
                                    MessageId::WorkspaceDraftProjectSearch
                                } else {
                                    MessageId::SessionModelSearch
                                },
                            ));
                        }
                        let rows = each(
                            move || {
                                groups
                                    .iter()
                                    .filter_map(|(id, label, choices)| {
                                        let choices: Vec<_> = choices
                                            .iter()
                                            .filter(|(_, choice)| {
                                                filter.is_none_or(|search| {
                                                    search::matches(search, choice)
                                                })
                                            })
                                            .cloned()
                                            .collect();
                                        (!choices.is_empty())
                                            .then(|| (id.clone(), label.clone(), choices))
                                    })
                                    .collect::<Vec<_>>()
                            },
                            |group| group.0.clone(),
                            move |group, _| {
                                let (_, label, _) = group.get_untracked();
                                let mut section = view()
                                    .role(AccessibilityRole::Group)
                                    .optional_label(label.clone().map(SharedString::from));
                                if let Some(label) = label {
                                    section = section.child(
                                        text(label)
                                            .modern_type(typography::PICKER_GROUP)
                                            .text_color(style::color(ColorRole::Quiet))
                                            .px(px(dimension::PICKER_GROUP_INSET_X))
                                            .pt(px(dimension::PICKER_GROUP_INSET_TOP))
                                            .pb(px(dimension::PICKER_GROUP_INSET_BOTTOM)),
                                    );
                                }
                                let row_search = row_search.clone();
                                section.child(each(
                                    move || group.get().2,
                                    |(_, choice)| choice.id.clone(),
                                    move |choice, _| {
                                        let (order, choice) = choice.get_untracked();
                                        let selected = choice.selected;
                                        let label: SharedString = choice.label.clone().into();
                                        let aria_label =
                                            choice.aria_label.clone().map(SharedString::from);
                                        let thinking = thinking();
                                        let tooltip = choice
                                            .tooltip
                                            .clone()
                                            .filter(|value| !value.trim().is_empty())
                                            .or_else(|| {
                                                thinking
                                                    .then(|| choice.description.clone())
                                                    .flatten()
                                                    .filter(|value| !value.trim().is_empty())
                                            });
                                        let mut content = view()
                                            .flex_col()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .gap(px(2.25))
                                            .child(
                                                text(label)
                                                    .min_w(px(0.0))
                                                    .truncate()
                                                    .modern_type(typography::PICKER_OPTION)
                                                    .text_color(style::color(ColorRole::Text)),
                                            );
                                        if !thinking
                                            && let Some(description) = &choice.description
                                            && !description.trim().is_empty()
                                        {
                                            content = content.child(
                                                text(SharedString::from(description.clone()))
                                                    .min_w(px(0.0))
                                                    .truncate()
                                                    .modern_type(typography::PICKER_DETAIL)
                                                    .text_color(style::color(ColorRole::Muted)),
                                            );
                                        }
                                        if let Some(tooltip) = tooltip {
                                            content = content.tooltip(
                                                octarium_ui_kit::occlusion::TooltipContent(
                                                    view()
                                                        .p(px(space::SM))
                                                        .rounded(px(style::shape::CONTROL))
                                                        .border(px(dimension::BORDER))
                                                        .border_color(style::color(
                                                            ColorRole::Border,
                                                        ))
                                                        .bg(style::color(ColorRole::Raised))
                                                        .child(
                                                            text(SharedString::from(tooltip))
                                                                .modern_type(typography::UI)
                                                                .text_color(style::color(
                                                                    ColorRole::Text,
                                                                )),
                                                        )
                                                        .into_element(),
                                                ),
                                            );
                                        }
                                        let item = element_ref();
                                        let enabled = choice.enabled;
                                        if let Some(search) = &row_search {
                                            let enabled = enabled.clone();
                                            search.register(order, item, move || enabled());
                                        }
                                        let row = picker_row_ref(selected, item)
                                            .role(Some(AccessibilityRole::MenuItemRadio))
                                            .accessibility_label(aria_label)
                                            .checked(Some(selected))
                                            .disabled(move || !enabled())
                                            .on_select(move || (choice.select)())
                                            .child(content);
                                        // The row reverses its children, so the mark is
                                        // appended to sit before the text on screen.
                                        match choice.mark {
                                            Some(mark) => row.child(row_mark(mark)),
                                            None => row,
                                        }
                                    },
                                ))
                            },
                        );
                        // Thinking keeps its natural height. Agent and Model rows are the bounded
                        // scroll region; Model's field above and hint below stay pinned.
                        let list = if search.is_some() {
                            let list =
                                list.child(scrolling_rows(
                                    view().flex_col().w_full().min_w(px(0.0)).child(rows).child(
                                        when(
                                            move || {
                                                empty_choices.iter().all(|choice| {
                                                    empty_search.is_some_and(|search| {
                                                        !search::matches(search, choice)
                                                    })
                                                })
                                            },
                                            move || {
                                                text(move || {
                                                    tr(
                                                        copy,
                                                        if project() {
                                                            MessageId::WorkspaceDraftProjectNoMatch
                                                        } else {
                                                            MessageId::SessionModelsNoMatch
                                                        },
                                                        &[],
                                                    )
                                                })
                                                .modern_type(typography::PICKER_DETAIL)
                                                .text_color(style::color(ColorRole::Muted))
                                                .p(px(space::SM))
                                            },
                                        ),
                                    ),
                                ));
                            if model() {
                                list.child(ModelSearch::footer(copy))
                            } else {
                                list
                            }
                        } else if thinking_footer {
                            list.child(rows).child(ModelSearch::footer(copy))
                        } else {
                            list.child(scrolling_rows(
                                view().flex_col().w_full().min_w(px(0.0)).child(rows),
                            ))
                        };
                        if let Some(action) = action.clone() {
                            let item = element_ref();
                            let enabled = action.enabled.clone();
                            if let Some(search) = &search {
                                let enabled = enabled.clone();
                                search.register(choices.len(), item, move || enabled());
                            }
                            list.child(
                                view()
                                    .border_t(px(dimension::BORDER))
                                    .border_color(style::surface_border())
                                    .pt(px(space::XXS))
                                    .child(
                                        picker_row_ref(false, item)
                                            .accessibility_label(Some(
                                                tr(copy, action.label, &[]).into(),
                                            ))
                                            .disabled(move || !enabled())
                                            .on_select(move || (action.select)())
                                            .child(
                                                text(move || tr(copy, action.label, &[]))
                                                    .flex_1()
                                                    .modern_type(typography::PICKER_OPTION)
                                                    .text_color(style::color(ColorRole::Text)),
                                            )
                                            .child(
                                                style::icon(action.icon)
                                                    .size(px(dimension::MENU_ICON))
                                                    .text_color(style::color(ColorRole::Muted)),
                                            ),
                                    ),
                            )
                        } else {
                            list
                        }
                    },
                )),
        )
}
/// Agent and Model share the wider picker; Thinking keeps its narrow column.
/// Height is the content's own: Menu's popup takes its natural height; only the
/// Agent and Model row lists are capped (see [`picker_list`]).
#[cfg(test)]
fn picker_menu(kind: impl Fn() -> ComposerPickerKind + Copy + 'static) -> nsh_base::MenuElement {
    picker_menu_at(kind, Placement::Top, Align::Start)
}

fn picker_menu_at(
    kind: impl Fn() -> ComposerPickerKind + Copy + 'static,
    placement: Placement,
    align: Align,
) -> nsh_base::MenuElement {
    octarium_ui_kit::occlusion::menu()
        .placement(placement)
        .align(align)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            s.modern_menu_card()
                .w(move || px(picker_popup_max_width(kind(), viewport::size().width.0)))
        })
}

/// The popup's width in a window that reports `window_width`.
///
/// A host that draws the app in a window of its own reports *that* window — the
/// GPUI Fast host reports the invisible 1 × 1 point runner window it hosts the
/// engine in — which would collapse the picker to its own padding. Room that
/// cannot hold a menu bounds nothing, so the picker keeps its own width there.
fn picker_popup_max_width(kind: ComposerPickerKind, window_width: f32) -> f32 {
    let width = picker_popup_width(kind);
    viewport::room(
        window_width,
        dimension::COMPOSER_POPUP_VIEWPORT_INSET,
        dimension::MENU_MIN_WIDTH,
    )
    .map_or(width, |room| width.min(room))
}

/// Agent rows are short names plus a mark, so they need less room than a model
/// id with its description; Thinking keeps its own narrow column.
fn picker_popup_width(kind: ComposerPickerKind) -> f32 {
    match kind {
        ComposerPickerKind::Thinking => dimension::COMPOSER_THINKING_POPUP,
        ComposerPickerKind::Agent => dimension::COMPOSER_AGENT_PICKER_POPUP,
        ComposerPickerKind::Project
        | ComposerPickerKind::Model
        | ComposerPickerKind::Options
        | ComposerPickerKind::QueueMode => dimension::COMPOSER_PICKER_POPUP,
    }
}

/// A row's own agent mark: monochrome artwork follows the row's foreground.
fn row_mark(mark: &'static AgentMark) -> Svg {
    octarium_ui_kit::brand::mark_icon(mark)
        .w(px(dimension::MENU_ICON))
        .h(px(dimension::MENU_ICON))
        .text_color(style::color(ColorRole::Body))
}

/// The popup's content column. Agent and Model cap it to the popup's own room,
/// so only their rows scroll (see [`scrolling_rows`]) while Model's field and hint
/// stay pinned. Thinking takes its natural height and never scrolls. Menu still
/// owns keyboard reveal in its outer view; each row's focus reveal scrolls the
/// rows view that holds it.
fn picker_list(bounded: bool) -> nsh_core::element::View {
    let list = view().flex_col().flex_none().min_w(px(0.0));
    if bounded {
        list.max_h(move || {
            px(picker_list_max_height(viewport::room(
                viewport::size().height.0,
                0.0,
                dimension::VIEWPORT_BOUNDING_FLOOR,
            )))
        })
    } else {
        list
    }
}

fn scrolling_rows(content: nsh_core::element::View) -> nsh_core::element::Scroll {
    scroll()
        .flex_shrink(1.0)
        .min_h(px(0.0))
        .w_full()
        .child(content)
}

/// The row list's cap for a window of `window_height`: the picker's own limit,
/// or half the window when that is shorter, minus the popup's padding and border.
/// A host report that cannot bound a popup leaves the picker's own limit in
/// charge instead of capping the list against the wrong window.
fn picker_list_max_height(window_height: Option<f32>) -> f32 {
    let popup = window_height.map_or(dimension::COMPOSER_POPUP_MAX_HEIGHT, |height| {
        dimension::COMPOSER_POPUP_MAX_HEIGHT.min(height * dimension::COMPOSER_POPUP_HEIGHT_FRACTION)
    });
    (popup - 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER)).max(0.0)
}

#[cfg(test)]
fn picker_row(selected: bool) -> nsh_base::MenuItemElement {
    picker_row_ref(selected, element_ref())
}

fn picker_row_ref(selected: bool, item: ElementRef) -> nsh_base::MenuItemElement {
    // Observe the same native host without replacing MenuItem's own focus
    // listener. Reveal scrolls the nearest scrolling ancestor synchronously.
    item.on_focus_in(move || {
        item.reveal(
            nsh_core::RevealOptions::default()
                .vertical(nsh_core::ScrollAlignment::Nearest)
                .animated(false),
        );
    });
    style::picker_option().element_ref(&item).indicator(
        style::icon("check")
            .w(px(14.25))
            .h(px(14.25))
            .text_color(style::color(ColorRole::Accent))
            .opacity(if selected { 1.0 } else { 0.0 }),
    )
}

/// Strip a trailing `" · <provider>"` suffix from a model trigger label so
/// the composer trigger displays only the model name while keeping advertised
/// choice labels and search intact in the popup.
fn model_trigger_display(value: &str) -> String {
    match value.rsplit_once(" · ") {
        Some((model, provider)) if !model.trim().is_empty() && !provider.trim().is_empty() => {
            model.trim_end().to_owned()
        }
        _ => value.to_owned(),
    }
}

#[cfg(test)]
mod tests;

fn submission(scope: &MenuScope, choice: &SettingChoice) -> SettingsSubmission {
    SettingsSubmission {
        target: scope.target.clone(),
        input: SettingsInput::Choice {
            slot: match scope.slot {
                Slot::Agent => SettingsSlot::Agent,
                Slot::Model => SettingsSlot::Model,
                Slot::Thinking => SettingsSlot::Thinking,
                Slot::Options => SettingsSlot::Options,
            },
            choice: choice.clone(),
        },
        submission: 0,
    }
}
