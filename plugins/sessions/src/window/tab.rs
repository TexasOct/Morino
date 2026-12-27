//! One session as a Dock tab: merged title/agent, labels, glyph and close and
//! rename policy.
//!
//! The merge rules live here so the window persists exactly what this tab
//! shows: an observed row wins once it is not loading history, a saved label
//! carries a cold or still-loading session.
use morino_api::{Command, ServiceId, SessionKey, WorkspaceKey};
use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
mod activity;
mod drag;

use std::{cell::RefCell, rc::Rc};

pub use activity::{SessionActivityTracker, SessionTabSnapshot};
pub use drag::source_selection_after_drag;
use morino_domain::{RuntimeState, workspace::TerminalAgentKind};
use morino_ui_kit::{
    brand::{self, AgentMark},
    style,
};
use morino_ui_surface::frame::close::{CloseKind, ClosePrompt, ClosePromptItem};
use nsh_core::prelude::*;

#[derive(Debug, PartialEq, Eq)]
pub enum RenameError {
    Empty,
    Invalid,
}

pub type Copy = ReadSignal<Rc<RefCell<I18n>>>;
/// The session's observed settings entry, when the window has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsFacts {
    pub agent: Option<String>,
    pub history_loading: bool,
}

/// A persisted tab label: the window's saved title and adapted agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedLabel {
    pub title: String,
    pub agent: Option<TerminalAgentKind>,
}

/// What the window knows about one session at publication time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionTabFacts {
    pub observed_title: Option<String>,
    pub settings: Option<SettingsFacts>,
    pub saved: Option<SavedLabel>,
}

impl SessionTabFacts {
    /// Build the merge inputs from host-owned facts.
    pub fn from_host(
        observed_title: Option<String>,
        settings: Option<SettingsFacts>,
        saved: Option<SavedLabel>,
    ) -> Self {
        Self {
            observed_title,
            settings,
            saved,
        }
    }

    /// The close title and identity mark this session shows: an observed row
    /// wins unless it is still loading history, and a saved label fills a cold
    /// or unnamed session.
    pub fn merged(&self) -> (String, Option<&'static AgentMark>) {
        let agent = match &self.settings {
            Some(settings) if settings.agent.is_some() || !settings.history_loading => {
                settings.agent.as_deref().and_then(brand::agent_mark)
            }
            _ => self
                .saved
                .as_ref()
                .and_then(|label| label.agent)
                .map(brand::adapted_mark),
        };
        let observed = self.observed_title.as_deref().unwrap_or_default();
        let loading = self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.history_loading);
        let waiting_for_title = self.observed_title.is_none()
            || (loading && (observed.trim().is_empty() || observed == "Untitled session"));
        let title = if waiting_for_title {
            self.saved
                .as_ref()
                .map_or(observed, |label| label.title.as_str())
        } else {
            observed
        };
        (title.to_owned(), agent)
    }
}

/// One session tab's presentation, close policy and rename rules.
pub struct SessionTab {
    pub facts: SessionTabFacts,
    pub state: Option<RuntimeState>,
    /// Localized copy, absent when the host only asks for close policy.
    pub copy: Option<Copy>,
}

impl SessionTab {
    pub fn close_title(&self) -> String {
        self.facts.merged().0
    }

    pub fn agent(&self) -> Option<&'static AgentMark> {
        self.facts.merged().1
    }

    pub fn title(&self) -> String {
        let raw = self.close_title();
        if raw.trim().is_empty() || raw == "Untitled session" {
            match self.copy {
                Some(copy) => copy.with(|i18n| {
                    i18n.borrow_mut()
                        .tr_ref(crate::i18n::SessionsMessage::SessionsUntitled, &[])
                }),
                None => raw,
            }
        } else {
            raw
        }
    }

    /// A session that may still be running asks before stopping; any other
    /// state closes directly.
    pub fn close_kind(&self) -> CloseKind {
        Self::close_kind_for(self.state.as_ref(), &self.close_title())
    }

    /// The same rule for a host that already holds the merged label.
    pub fn close_kind_for(state: Option<&RuntimeState>, title: &str) -> CloseKind {
        if state.is_some_and(RuntimeState::blocks_archive) {
            CloseKind::Confirm(session_close_prompt(title))
        } else {
            CloseKind::Direct
        }
    }
}

impl SessionTab {
    pub fn accessibility(&self) -> String {
        let title = self.title();
        let status = self
            .state
            .as_ref()
            .and_then(|state| {
                self.copy.map(|copy| {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::message::locale::runtime(state), &[])
                    })
                })
            })
            .unwrap_or_default();
        match self.copy {
            Some(copy) => copy.with(|i18n| {
                i18n.borrow_mut().tr_ref(
                    crate::i18n::SessionsMessage::SessionsOpen,
                    &[
                        ("title", UiValue::Text(title)),
                        ("state", UiValue::Text(status)),
                    ],
                )
            }),
            None => title,
        }
    }

    pub fn decoration(&self) -> AnyElement {
        let agent = self.agent();
        let brand = |agent: Option<&'static AgentMark>| match agent {
            Some(mark) => brand::mark_icon(mark).into_element(),
            None => style::icon("message-square").into_element(),
        };
        brand(agent)
    }
}

/// A session name is nonempty and already trimmed; the agent rejects anything
/// else at admission.
pub fn validate_session_title(name: &str) -> Result<(), RenameError> {
    if name.is_empty() {
        return Err(RenameError::Empty);
    }
    if name.trim() != name {
        return Err(RenameError::Invalid);
    }
    Ok(())
}

pub fn close_summary(count: usize) -> Option<ClosePromptItem> {
    (count > 0).then(|| ClosePromptItem {
        weight: 10,
        label: UiText::from_ref(crate::i18n::SessionsMessage::WorkspaceCloseCountSessions)
            .with_arg("count", UiValue::Unsigned(count as u64)),
    })
}

/// A captured session rename: the admission facts the window must still see.
#[derive(Clone)]
pub struct RenameCapture {
    pub request: u64,
    pub service: ServiceId,
    pub session: SessionKey,
    pub opening_incarnation: u64,
    pub agent: String,
}

impl RenameCapture {
    /// The rename command this capture may still submit.
    pub fn command(&self, name: String) -> Result<Command, String> {
        if validate_session_title(&name).is_err() {
            return Err("Use a nonempty session name".into());
        }
        Ok(Command::RenameSession {
            session: self.session.clone(),
            name,
            expected_service: self.service.clone(),
            expected_opening_incarnation: self.opening_incarnation,
        })
    }

    /// The menu's captured admission is still the one live row.
    pub fn is_current(
        &self,
        request: u64,
        scope: Option<(&ServiceId, &WorkspaceKey)>,
        rows: &[(&SessionKey, Option<u64>)],
        settings_agent: Option<&str>,
    ) -> bool {
        request == self.request
            && scope == Some((&self.service, &self.session.workspace))
            && self.service.backend == self.session.workspace.backend
            && rows.iter().filter(|(key, _)| **key == self.session).count() == 1
            && rows.iter().any(|(key, incarnation)| {
                **key == self.session && *incarnation == Some(self.opening_incarnation)
            })
            && matches!(self.agent.as_str(), "pi" | "codex" | "claude")
            && settings_agent == Some(self.agent.as_str())
    }
}

/// Confirmation copy for stopping a running session.
pub fn session_close_prompt(title: &str) -> ClosePrompt {
    ClosePrompt::new(
        UiText::from_ref(crate::i18n::SessionsMessage::SessionConfirmCloseTitle)
            .with_arg("title", UiValue::Text(title.to_owned())),
        UiText::from_ref(crate::i18n::SessionsMessage::NoticeStopAndClose),
        UiText::message(MessageId::CommonCancel),
    )
    .with_detail(UiText::from_ref(
        crate::i18n::SessionsMessage::SessionConfirmCloseDetail,
    ))
}

#[cfg(test)]
mod tests;
