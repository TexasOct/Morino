//! Localized Dock labels and agent evidence for one exact terminal observation.
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use nsh_core::prelude::*;
use octarium_api::terminal_agents::TerminalAgentSnapshot;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_i18n::{I18n, message::MessageId, message::UiText, message::UiValue};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::{
    brand,
    style::{self, StatusLight, dimension},
};
use octarium_ui_window::{
    dock::marks::status_glyph,
    window::{
        close::{CloseKind, ClosePrompt},
        tab::Tab,
    },
};

use super::{TerminalActions, TerminalPageText, TerminalTabState, localize_terminal_page_text};
use crate::{controller::TerminalController, pty::ProgramStatus};

/// What a tab needs from one retained terminal binding. The host builds it from
/// the connection; the Dock reads it without owning the binding.
#[derive(Clone)]
pub struct TabProjection {
    pub request: u64,
    /// The workspace this binding belongs to; the Dock aggregates its lights.
    pub workspace: octarium_api::WorkspaceKey,
    pub actions: TerminalActions,
    pub state: Memo<TerminalTabState>,
    pub agent_kind: Option<TerminalAgentKind>,
    pub agent: Memo<Option<Arc<TerminalAgentSnapshot>>>,
    pub program_status: Option<Memo<Option<ProgramStatus>>>,
}

/// One terminal tab's presentation and close policy.
pub struct TerminalTab {
    /// Owned so the Dock can project a tab without borrowing the observation map.
    pub projection: Option<TabProjection>,
    /// The intent the host already knows, for tabs without an observation.
    pub agent_kind: Option<octarium_domain::workspace::TerminalAgentKind>,
    /// The activity light, absent when the host only projects labels.
    pub status: Option<Memo<StatusLight>>,
    /// Localized copy, absent when the host only asks for close policy.
    pub copy: Option<ReadSignal<Rc<RefCell<I18n>>>>,
}

impl TerminalTab {
    fn label(&self) -> TerminalTabLabel {
        let (state, intent, observed, program) = self.projection.as_ref().map_or(
            (TerminalTabState::NotStarted, None, None, None),
            |projection| {
                (
                    projection.state.get(),
                    projection.agent_kind,
                    projection.agent.get(),
                    projection.program_status.and_then(|status| status.get()),
                )
            },
        );
        let intent = self.agent_kind.or(intent);
        match self.copy {
            Some(copy) => copy.with(|i18n| {
                label_with_program(
                    &mut i18n.borrow_mut(),
                    state,
                    intent,
                    observed.as_deref(),
                    program.as_ref(),
                )
            }),
            None => {
                let mut i18n = I18n::new(octarium_domain::settings::locale::SupportedLocale::EnUs);
                label_with_program(
                    &mut i18n,
                    state,
                    intent,
                    observed.as_deref(),
                    program.as_ref(),
                )
            }
        }
    }

    /// The identity mark this tab shows: the observed agent, else its intent.
    pub fn agent(&self) -> Option<&'static octarium_ui_theme::brand::AgentMark> {
        self.label()
            .agent
            .map(octarium_ui_theme::brand::adapted_mark)
    }

    /// The same rule for a controller view, which has no tab projection yet.
    pub fn is_active_controller(state: crate::controller::TerminalState) -> bool {
        use crate::controller::TerminalState;
        matches!(
            state,
            TerminalState::Launching
                | TerminalState::Running
                | TerminalState::Closing
                | TerminalState::CloseFailed
        )
    }

    /// The one running-state rule, shared with window-level prompts.
    pub fn is_active(state: TerminalTabState) -> bool {
        matches!(
            state,
            TerminalTabState::Starting | TerminalTabState::Running | TerminalTabState::Closing
        )
    }

    /// A terminal is asked about while a process may still be running; a
    /// never-started or exited terminal closes directly.
    pub fn close_kind(&self) -> CloseKind {
        close_kind(self.projection.as_ref(), || None)
    }
}

/// A retained process can still own the binding before its tab is mounted.
pub fn close_kind(
    projection: Option<&TabProjection>,
    retained: impl FnOnce() -> Option<crate::controller::TerminalState>,
) -> CloseKind {
    let active = match projection {
        Some(projection) => TerminalTab::is_active(projection.state.get()),
        None => retained().is_some_and(TerminalTab::is_active_controller),
    };
    if active {
        CloseKind::Confirm(terminal_close_prompt(projection))
    } else {
        CloseKind::Direct
    }
}

impl Tab for TerminalTab {
    fn title(&self) -> String {
        self.label().title
    }

    fn close_title(&self) -> String {
        self.label().close_title
    }

    fn accessibility(&self) -> String {
        self.label().accessibility
    }

    fn dirty(&self) -> bool {
        false
    }

    /// The terminal glyph is its own light; an observed agent brand follows it.
    fn decoration(&self) -> AnyElement {
        let mark = self.label().agent.map(brand::adapted_mark);
        view()
            .flex_row()
            .items_center()
            .gap(px(dimension::TAB_MARK_GAP))
            .child(match self.status {
                Some(status) => status_glyph(status, "terminal").into_element(),
                None => style::icon("terminal").into_element(),
            })
            .child(when(
                move || mark.is_some(),
                move || match mark {
                    Some(mark) => brand::mark_icon(mark).into_element(),
                    None => style::icon("message-square").into_element(),
                },
            ))
            .into_element()
    }
}

/// What the window knows about terminals, for counting.
#[derive(Default)]
pub struct CloseSnapshot {
    pub tabs: Vec<TerminalTabState>,
    pub controllers: Vec<ControllerSnapshot>,
}
/// One retained controller: its last view, if any, plus its generation.
pub struct ControllerSnapshot {
    pub state: Option<crate::controller::TerminalState>,
    pub generation: u64,
}

pub fn close_summary(
    snapshot: &CloseSnapshot,
) -> Option<octarium_ui_window::window::close::ClosePromptItem> {
    let count = snapshot
        .tabs
        .iter()
        .filter(|state| TerminalTab::is_active(**state))
        .count()
        + snapshot
            .controllers
            .iter()
            .filter(|controller| {
                controller
                    .state
                    .map_or(controller.generation != 0, |state| {
                        TerminalTab::is_active_controller(state)
                    })
            })
            .count();
    (count > 0).then(|| octarium_ui_window::window::close::ClosePromptItem {
        icon: "terminal",
        label: UiText::message(MessageId::WorkspaceCloseCountTerminals)
            .with_arg("count", UiValue::Unsigned(count as u64)),
        danger: true,
    })
}

/// Facts the window publishes to build a terminal tab.
pub struct TabHost {
    pub projection: Option<TabProjection>,
    pub agent_kind: Option<TerminalAgentKind>,
    pub status: Option<Memo<StatusLight>>,
    pub copy: Option<ReadSignal<Rc<RefCell<I18n>>>>,
}

pub const KIND_ID: KindId = KindId::from_static("terminal");
pub const NATIVE_BODY: Option<&'static str> = Some("terminal");

/// Builds a terminal tab from its identity and published host facts.
pub fn build_tab<'a>(
    identity: &'a dyn std::any::Any,
    host: Option<Box<dyn std::any::Any>>,
) -> Option<Box<dyn Tab + 'a>> {
    identity.downcast_ref::<u64>()?;
    let host = *host?.downcast::<TabHost>().ok()?;
    Some(Box::new(TerminalTab {
        projection: host.projection,
        agent_kind: host.agent_kind,
        status: host.status,
        copy: host.copy,
    }))
}

/// Retained terminal mounting helpers.
pub struct Kind;
pub const KIND: Kind = Kind;

/// The confirmation copy for a terminal that may still be running.
pub fn terminal_close_prompt(projection: Option<&TabProjection>) -> ClosePrompt {
    let name = projection.and_then(|projection| {
        projection
            .agent
            .get()
            .and_then(|snapshot| {
                snapshot
                    .session_name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| Some(agent_product_name(snapshot.kind).to_owned()))
            })
            .or_else(|| {
                let reported = projection.program_status.and_then(|status| status.get());
                reported
                    .as_ref()
                    .and_then(|report| {
                        TerminalAgentKind::from_program_status_app(report.app.as_deref()?)
                    })
                    .or_else(|| {
                        (projection.state.get() != TerminalTabState::Running)
                            .then_some(projection.agent_kind)
                            .flatten()
                    })
                    .map(|kind| agent_product_name(kind).to_owned())
            })
    });
    let title = match name {
        Some(name) if !name.trim().is_empty() => {
            UiText::message(MessageId::TerminalConfirmCloseNamedTitle)
                .with_arg("title", UiValue::Text(name))
        }
        _ => UiText::message(MessageId::TerminalConfirmCloseTitle),
    };
    ClosePrompt::new(
        title,
        UiText::message(MessageId::TerminalConfirmCloseDetail),
    )
    .with_confirm_label(UiText::message(MessageId::TerminalCloseAction))
    .with_danger(true)
    .with_icon("terminal")
}

pub fn observe_terminal_tab_agent(
    controller: TerminalController,
) -> (
    Memo<Option<Arc<TerminalAgentSnapshot>>>,
    Memo<Option<ProgramStatus>>,
) {
    let initial = controller.latest();
    let agent = signal(initial.as_ref().and_then(|view| view.agent.clone()));
    let program = signal(initial.and_then(|view| view.program_status.clone()));
    // Tabs observe failed and exited outcomes too. A busy latest()
    // leaves the last observation intact. Agent kind is tab metadata, not an
    // animation: a slow rate is enough and keeps the engine out of 60 Hz.
    let period = if crate::perf::legacy() {
        Duration::from_millis(16)
    } else {
        Duration::from_millis(200)
    };
    let polling = set_interval(period, move || {
        crate::perf::count(crate::perf::Counter::AgentTick);
        if let Some(view) = controller.latest() {
            if agent.get_untracked() != view.agent {
                agent.set(view.agent.clone());
            }
            if program.get_untracked() != view.program_status {
                program.set(view.program_status.clone());
            }
        }
    });
    cleanup(move || polling.cancel());
    (
        computed(move || agent.get()),
        computed(move || program.get()),
    )
}

pub struct TerminalTabLabel {
    pub title: String,
    pub close_title: String,
    pub accessibility: String,
    pub agent: Option<TerminalAgentKind>,
}

/// Intent supplies the brand until observed metadata arrives. Work and turn
/// status always come from the observation.
pub fn terminal_tab_label(
    copy: &mut I18n,
    state: TerminalTabState,
    intent: Option<TerminalAgentKind>,
    observed: Option<&TerminalAgentSnapshot>,
) -> TerminalTabLabel {
    label_with_program(copy, state, intent, observed, None)
}

fn label_with_program(
    copy: &mut I18n,
    state: TerminalTabState,
    intent: Option<TerminalAgentKind>,
    observed: Option<&TerminalAgentSnapshot>,
    program: Option<&ProgramStatus>,
) -> TerminalTabLabel {
    let matching_program = program
        .filter(|_| state == TerminalTabState::Running)
        .and_then(|report| {
            // Done and error are one-shot light states; the tab keeps the
            // product's live activity text instead of repeating a result.
            if !matches!(
                report.state,
                crate::pty::ProgramState::Working
                    | crate::pty::ProgramState::WaitingForInput
                    | crate::pty::ProgramState::WaitingForPermission
                    | crate::pty::ProgramState::WaitingForAuth
            ) {
                return None;
            }
            let kind = TerminalAgentKind::from_program_status_app(report.app.as_deref()?)?;
            observed.is_none_or(|agent| agent.kind == kind).then_some((
                kind,
                report.state,
                report.progress,
            ))
        });
    let intent = (state != TerminalTabState::Running)
        .then_some(intent)
        .flatten();
    let (close_title, status, agent) = if let Some((kind, activity, progress)) = matching_program {
        let title = observed
            .and_then(|agent| {
                agent
                    .session_name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
            })
            .unwrap_or_else(|| agent_product_name(kind));
        // The tab light carries the state; the accessible name keeps the
        // reported progress without a second inline strip.
        let mut status =
            localize_terminal_page_text(copy, TerminalPageText::ProgramStatus(activity));
        if let Some(progress) = progress {
            status.push_str(&format!(" · {progress}%"));
        }
        (title.to_owned(), status, Some(kind))
    } else {
        match observed {
            Some(agent) => {
                let (title, status) = agent_label(copy, agent);
                (title, status, Some(agent.kind))
            }
            None => (
                intent.map(agent_product_name).unwrap_or_default().into(),
                localize_terminal_page_text(copy, state_copy(state)),
                intent,
            ),
        }
    };
    let title = if close_title.is_empty() {
        localize_terminal_page_text(copy, TerminalPageText::Title)
    } else {
        close_title.clone()
    };
    TerminalTabLabel {
        accessibility: format!("{title} · {status}"),
        title,
        close_title,
        agent,
    }
}

pub fn agent_product_name(kind: TerminalAgentKind) -> &'static str {
    kind.name()
}

fn agent_label(copy: &mut I18n, agent: &TerminalAgentSnapshot) -> (String, String) {
    use octarium_api::terminal_agents::{
        TerminalAgentCoverage as C, TerminalAgentLifecycle as L, TerminalAgentWork as W,
    };
    let title = agent
        .session_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| agent_product_name(agent.kind).into());
    let work = match agent.lifecycle {
        L::Starting => MessageId::TerminalAgentStarting,
        L::Stopping => MessageId::TerminalAgentStopping,
        L::Exited => MessageId::TerminalAgentExited,
        L::StartFailed => MessageId::TerminalAgentStartFailed,
        L::Alive => {
            if matches!(agent.coverage, C::Disconnected | C::Unsupported) {
                MessageId::TerminalAgentUnknown
            } else {
                match agent.work {
                    W::Unknown => MessageId::TerminalAgentUnknown,
                    W::Ready => MessageId::TerminalAgentReady,
                    W::Working => MessageId::TerminalAgentWorking,
                    W::WaitingForInput => MessageId::TerminalAgentWaitingForInput,
                    W::WaitingForPermission => MessageId::TerminalAgentWaitingForPermission,
                }
            }
        }
    };
    let coverage = match agent.coverage {
        C::Healthy => None,
        C::Partial => Some(MessageId::TerminalAgentPartial),
        C::Disconnected => Some(MessageId::TerminalAgentDisconnected),
        C::Unsupported => Some(MessageId::TerminalAgentUnsupported),
    };
    let work = copy.tr(work, &[]);
    let status = match coverage {
        Some(id) => format!("{work} · {}", copy.tr(id, &[])),
        None => work,
    };
    use octarium_api::terminal_agents::TerminalAgentTurn as T;
    let turn = match agent.last_turn {
        T::Unknown => MessageId::TerminalAgentTurnUnknown,
        T::InProgress => MessageId::TerminalAgentTurnInProgress,
        T::Ended => MessageId::TerminalAgentTurnEnded,
        T::Failed => MessageId::TerminalAgentTurnFailed,
        T::Interrupted => MessageId::TerminalAgentTurnInterrupted,
    };
    (title, format!("{status} · {}", copy.tr(turn, &[])))
}

fn state_copy(state: TerminalTabState) -> TerminalPageText {
    use TerminalPageText as P;
    use TerminalTabState as T;
    match state {
        T::NotStarted => P::NotStarted,
        T::Starting => P::Starting,
        T::Running => P::Running,
        T::Closing => P::Closing,
        T::Exited => P::Exited(None),
        T::Failed => P::Failed,
    }
}

mod activity;
#[cfg(test)]
mod tests;
pub use activity::{ActivityScope, activity};
