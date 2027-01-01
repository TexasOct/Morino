#![allow(clippy::type_complexity)]
//! Localized Dock labels and agent evidence for one exact terminal observation.
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use morino_api::{WorkspaceKey, terminal_agents::TerminalAgentSnapshot};
use morino_domain::{
    settings::locale::SupportedLocale,
    workspace::{TerminalAgentKind, normalize_osc_title},
};
use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use morino_ui_kit::brand::{self, AgentMark};
use morino_ui_surface::frame::close::{CloseKind, ClosePrompt, ClosePromptItem};
use nsh_core::prelude::*;

use super::{TerminalActions, TerminalPageText, TerminalTabState, localize_terminal_page_text};
use crate::{
    controller::TerminalController,
    perf::Counter,
    pty::{ProgramState, ProgramStatus},
};

/// What a tab needs from one retained terminal binding. The host builds it from
/// the connection; the Dock reads it without owning the binding.
#[derive(Clone)]
pub struct TabProjection {
    pub request: u64,
    /// The workspace this binding belongs to; the Dock aggregates its lights.
    pub workspace: WorkspaceKey,
    pub actions: TerminalActions,
    pub state: Memo<TerminalTabState>,
    pub agent_kind: Option<TerminalAgentKind>,
    pub agent: Memo<Option<Arc<TerminalAgentSnapshot>>>,
    /// The terminal program's OSC 0/2 title. Like iTerm2, it names a plain
    /// terminal tab; an admitted agent owns the label in agent mode instead.
    pub title: Memo<String>,
    pub program_status: Option<Memo<Option<ProgramStatus>>>,
}

/// One terminal tab's presentation and close policy.
pub struct TerminalTab {
    /// Owned so the Dock can project a tab without borrowing the observation map.
    pub projection: Option<TabProjection>,
    /// The intent the host already knows, for tabs without an observation.
    pub agent_kind: Option<TerminalAgentKind>,
    /// The activity light, absent when the host only projects labels.
    /// Localized copy, absent when the host only asks for close policy.
    pub copy: Option<ReadSignal<Rc<RefCell<I18n>>>>,
}

impl TerminalTab {
    fn label(&self) -> TerminalTabLabel {
        let (state, intent, observed, program, title) = self.projection.as_ref().map_or(
            (
                TerminalTabState::NotStarted,
                None,
                None,
                None,
                String::new(),
            ),
            |projection| {
                (
                    projection.state.get(),
                    projection.agent_kind,
                    projection.agent.get(),
                    projection.program_status.and_then(|status| status.get()),
                    projection.title.get(),
                )
            },
        );
        let intent = self.agent_kind.or(intent);
        match self.copy {
            Some(copy) => copy.with(|i18n| {
                label_with_program_and_title(
                    &mut i18n.borrow_mut(),
                    state,
                    intent,
                    observed.as_deref(),
                    program.as_ref(),
                    &title,
                )
            }),
            None => {
                let mut i18n = I18n::new(SupportedLocale::EnUs);
                label_with_program_and_title(
                    &mut i18n,
                    state,
                    intent,
                    observed.as_deref(),
                    program.as_ref(),
                    &title,
                )
            }
        }
    }

    /// The identity mark this tab shows, resolved from OSC 7501 `app` first,
    /// then OSC 0/2 title matching, with startup `intent` only before running.
    pub fn agent(&self) -> Option<&'static AgentMark> {
        self.label().agent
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

impl TerminalTab {
    /// This tab's appearance as data.
    pub fn labels(&self) -> TerminalTabLabel {
        self.label()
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

pub fn close_summary(snapshot: &CloseSnapshot) -> Option<ClosePromptItem> {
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
    close_summary_for_count(count)
}

/// One summary row for `count` running terminals.
pub fn close_summary_for_count(count: usize) -> Option<ClosePromptItem> {
    (count > 0).then(|| {
        ClosePromptItem::new(
            UiText::from_ref(crate::i18n::TerminalMessage::WorkspaceCloseCountTerminals)
                .with_arg("count", UiValue::Unsigned(count as u64)),
            20,
        )
    })
}

pub const KIND_ID: &str = "terminal";
/// The kind as a static name, for open resource keys.
pub const KIND_NAME: &str = "terminal";
/// Unlocalized fallback title for a plain terminal tab before OSC 0/2 arrives.
pub(crate) const DEFAULT_TERMINAL_TAB_TITLE: &str = "Terminal";

/// Retained terminal mounting helpers.
pub struct Kind;
pub const KIND: Kind = Kind;

/// The confirmation copy for a terminal that may still be running.
pub fn terminal_close_prompt(projection: Option<&TabProjection>) -> ClosePrompt {
    let name = projection.and_then(|projection| {
        let normalized = normalize_osc_title(&projection.title.get());
        if !normalized.is_empty() {
            return Some(normalized);
        }
        matches!(
            projection.state.get(),
            TerminalTabState::NotStarted | TerminalTabState::Starting
        )
        .then_some(projection.agent_kind)
        .flatten()
        .map(|kind| agent_product_name(kind).to_owned())
    });
    let title = match name {
        Some(name) if !name.trim().is_empty() => {
            UiText::from_ref(crate::i18n::TerminalMessage::TerminalConfirmCloseNamedTitle)
                .with_arg("title", UiValue::Text(name))
        }
        _ => UiText::from_ref(crate::i18n::TerminalMessage::TerminalConfirmCloseTitle),
    };
    ClosePrompt::new(
        title,
        UiText::from_ref(crate::i18n::TerminalMessage::TerminalCloseAction),
        UiText::message(MessageId::CommonCancel),
    )
    .with_detail(UiText::from_ref(
        crate::i18n::TerminalMessage::TerminalConfirmCloseDetail,
    ))
}

pub fn observe_terminal_tab(
    controller: TerminalController,
) -> (
    Memo<String>,
    Memo<Option<Arc<TerminalAgentSnapshot>>>,
    Memo<Option<ProgramStatus>>,
) {
    let initial = controller.latest();
    let title = signal(
        initial
            .as_ref()
            .map(|view| view.title.clone())
            .unwrap_or_default(),
    );
    let agent = signal(initial.as_ref().and_then(|view| view.agent.clone()));
    let program = signal(initial.and_then(|view| view.program_status.clone()));
    // Tabs observe failed and exited outcomes too. A busy latest()
    // leaves the last observation intact. Agent kind is tab metadata, not an
    // animation: a slow rate is enough and keeps the engine out of 60 Hz.
    let period = Duration::from_millis(200);
    let polling = set_interval(period, move || {
        crate::perf::count(Counter::AgentTick);
        if let Some(view) = controller.latest() {
            if title.get_untracked() != view.title {
                title.set(view.title.clone());
            }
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
        computed(move || title.get()),
        computed(move || agent.get()),
        computed(move || program.get()),
    )
}

pub fn observe_terminal_tab_agent(
    controller: TerminalController,
) -> (
    Memo<Option<Arc<TerminalAgentSnapshot>>>,
    Memo<Option<ProgramStatus>>,
) {
    let (_, agent, program) = observe_terminal_tab(controller);
    (agent, program)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTabLabel {
    pub title: String,
    pub close_title: String,
    pub accessibility: String,
    pub agent: Option<&'static AgentMark>,
}

fn is_live_program_state(state: ProgramState) -> bool {
    matches!(
        state,
        ProgramState::Idle
            | ProgramState::Working
            | ProgramState::WaitingForInput
            | ProgramState::WaitingForPermission
            | ProgramState::WaitingForAuth
    )
}

fn is_active_program_state(state: ProgramState) -> bool {
    matches!(
        state,
        ProgramState::Working
            | ProgramState::WaitingForInput
            | ProgramState::WaitingForPermission
            | ProgramState::WaitingForAuth
    )
}

/// Resolve the brand mark shown on a terminal tab or sidebar row.
///
/// Priority:
/// 1. Live OSC 7501 `app=` (matches all 40+ bundled marks; excludes `Done`/`Error`
///    because daemon retains those after returning to the shell).
/// 2. OSC 0/2 title matching (Herdr-style spinner stripping + word/phrase/prefix rules).
/// 3. Startup `intent` only while `NotStarted`/`Starting` and `osc_title` is empty.
pub fn resolve_terminal_agent_mark(
    osc_title: &str,
    program: Option<&ProgramStatus>,
    state: TerminalTabState,
    intent: Option<TerminalAgentKind>,
) -> Option<&'static AgentMark> {
    match state {
        TerminalTabState::Running => {
            if let Some(report) = program
                && is_live_program_state(report.state)
                && let Some(mark) = report.app.as_deref().and_then(brand::agent_mark)
            {
                return Some(mark);
            }
            brand::match_osc_title(osc_title)
        }
        TerminalTabState::NotStarted | TerminalTabState::Starting => {
            if let Some(mark) = brand::match_osc_title(osc_title) {
                return Some(mark);
            }
            if normalize_osc_title(osc_title).is_empty() {
                return intent.map(brand::adapted_mark);
            }
            None
        }
        TerminalTabState::Closing | TerminalTabState::Exited | TerminalTabState::Failed => None,
    }
}

/// OSC 0/2 drives the displayed title (with leading spinner glyphs stripped);
/// OSC 7501 `app=` then OSC 0/2 drives the icon. Work and turn status keep
/// following live program status / observation evidence.
pub fn terminal_tab_label(
    copy: &mut I18n,
    state: TerminalTabState,
    intent: Option<TerminalAgentKind>,
    observed: Option<&TerminalAgentSnapshot>,
) -> TerminalTabLabel {
    label_with_program_and_title(copy, state, intent, observed, None, "")
}

fn label_with_program_and_title(
    copy: &mut I18n,
    state: TerminalTabState,
    intent: Option<TerminalAgentKind>,
    observed: Option<&TerminalAgentSnapshot>,
    program: Option<&ProgramStatus>,
    terminal_title: &str,
) -> TerminalTabLabel {
    let normalized = normalize_osc_title(terminal_title);
    let close_title = if !normalized.is_empty() {
        normalized
    } else if matches!(
        state,
        TerminalTabState::NotStarted | TerminalTabState::Starting
    ) {
        intent
            .map(|kind| agent_product_name(kind).to_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let title = if close_title.is_empty() {
        DEFAULT_TERMINAL_TAB_TITLE.to_owned()
    } else {
        close_title.clone()
    };
    let agent = resolve_terminal_agent_mark(terminal_title, program, state, intent);
    let matching_program = program
        .filter(|_| state == TerminalTabState::Running)
        .and_then(|report| {
            // Done and error are one-shot light states; the tab keeps the
            // product's live activity text instead of repeating a result.
            if !is_active_program_state(report.state) {
                return None;
            }
            let app = report.app.as_deref()?;
            brand::agent_mark(app)?;
            let kind = TerminalAgentKind::from_program_status_app(app);
            observed
                .is_none_or(|agent| kind == Some(agent.kind))
                .then_some((report.state, report.progress))
        });
    let status = if let Some((activity, progress)) = matching_program {
        let mut status =
            localize_terminal_page_text(copy, TerminalPageText::ProgramStatus(activity));
        if let Some(progress) = progress {
            status.push_str(&format!(" · {progress}%"));
        }
        status
    } else if let Some(observed) = observed {
        agent_status(copy, observed)
    } else {
        localize_terminal_page_text(copy, state_copy(state))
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

fn agent_status(copy: &mut I18n, agent: &TerminalAgentSnapshot) -> String {
    use morino_api::terminal_agents::{
        TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentWork,
    };
    let work = match agent.lifecycle {
        TerminalAgentLifecycle::Starting => crate::i18n::TerminalMessage::TerminalAgentStarting,
        TerminalAgentLifecycle::Stopping => crate::i18n::TerminalMessage::TerminalAgentStopping,
        TerminalAgentLifecycle::Exited => crate::i18n::TerminalMessage::TerminalAgentExited,
        TerminalAgentLifecycle::StartFailed => {
            crate::i18n::TerminalMessage::TerminalAgentStartFailed
        }
        TerminalAgentLifecycle::Alive => {
            if matches!(
                agent.coverage,
                TerminalAgentCoverage::Disconnected | TerminalAgentCoverage::Unsupported
            ) {
                crate::i18n::TerminalMessage::TerminalAgentUnknown
            } else {
                match agent.work {
                    TerminalAgentWork::Unknown => {
                        crate::i18n::TerminalMessage::TerminalAgentUnknown
                    }
                    TerminalAgentWork::Ready => crate::i18n::TerminalMessage::TerminalAgentReady,
                    TerminalAgentWork::Working => {
                        crate::i18n::TerminalMessage::TerminalAgentWorking
                    }
                    TerminalAgentWork::WaitingForInput => {
                        crate::i18n::TerminalMessage::TerminalAgentWaitingForInput
                    }
                    TerminalAgentWork::WaitingForPermission => {
                        crate::i18n::TerminalMessage::TerminalAgentWaitingForPermission
                    }
                }
            }
        }
    };
    let coverage = match agent.coverage {
        TerminalAgentCoverage::Healthy => None,
        TerminalAgentCoverage::Partial => Some(crate::i18n::TerminalMessage::TerminalAgentPartial),
        TerminalAgentCoverage::Disconnected => {
            Some(crate::i18n::TerminalMessage::TerminalAgentDisconnected)
        }
        TerminalAgentCoverage::Unsupported => {
            Some(crate::i18n::TerminalMessage::TerminalAgentUnsupported)
        }
    };
    let work = crate::i18n::tr(copy, work, &[]);
    let status = match coverage {
        Some(id) => format!("{work} · {}", crate::i18n::tr(copy, id, &[])),
        None => work,
    };
    use morino_api::terminal_agents::TerminalAgentTurn;
    let turn = match agent.last_turn {
        TerminalAgentTurn::Unknown => crate::i18n::TerminalMessage::TerminalAgentTurnUnknown,
        TerminalAgentTurn::InProgress => crate::i18n::TerminalMessage::TerminalAgentTurnInProgress,
        TerminalAgentTurn::Ended => crate::i18n::TerminalMessage::TerminalAgentTurnEnded,
        TerminalAgentTurn::Failed => crate::i18n::TerminalMessage::TerminalAgentTurnFailed,
        TerminalAgentTurn::Interrupted => {
            crate::i18n::TerminalMessage::TerminalAgentTurnInterrupted
        }
    };
    format!("{status} · {}", crate::i18n::tr(copy, turn, &[]))
}

fn state_copy(state: TerminalTabState) -> TerminalPageText {
    match state {
        TerminalTabState::NotStarted => TerminalPageText::NotStarted,
        TerminalTabState::Starting => TerminalPageText::Starting,
        TerminalTabState::Running => TerminalPageText::Running,
        TerminalTabState::Closing => TerminalPageText::Closing,
        TerminalTabState::Exited => TerminalPageText::Exited(None),
        TerminalTabState::Failed => TerminalPageText::Failed,
    }
}

mod activity;
#[cfg(test)]
mod tests;
pub use activity::{ActivityScope, activity};
