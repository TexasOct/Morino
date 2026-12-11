//! One session as a Dock tab: merged title/agent, labels, glyph and close and
//! rename policy.
//!
//! The merge rules live here so the window persists exactly what this tab
//! shows: an observed row wins once it is not loading history, a saved label
//! carries a cold or still-loading session.
mod activity;
mod drag;
pub mod host;

pub use activity::{SessionActivityTracker, SessionTabSnapshot};
pub use host::{
    SessionRowFacts, SessionTabHost, drag_identity as session_drag_identity,
    primary as session_primary, restore_host as session_restore_host,
    restore_selection as session_restore_selection, select as session_select,
};
pub mod saved;

pub use drag::source_selection_after_drag;

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::SessionKey;
use octarium_domain::RuntimeState;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::{
    brand::{self, AgentMark},
    style::{self, StatusLight},
};
use octarium_ui_window::{
    plugin::{SavedTab, TabParts},
    window::{
        close::{CloseKind, ClosePrompt},
        rename::RenameError,
    },
};

pub type Copy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;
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

    /// Persist the same label the tab shows as this feature's own envelope.
    pub fn saved(&self, key: &SessionKey) -> SavedTab {
        // Identity only: display metadata travels in the layout's shared tab
        // labels, so a title or agent change does not rewrite the tab payload.
        SavedTab::new(
            super::identity::KIND_ID,
            SAVED_SCHEMA,
            serde_json::json!({ "session": key }),
        )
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
    /// The activity light, absent when the host only projects labels.
    pub status: Option<Memo<StatusLight>>,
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

    fn title(&self) -> String {
        let raw = self.close_title();
        if raw.trim().is_empty() || raw == "Untitled session" {
            match self.copy {
                Some(copy) => {
                    copy.with(|i18n| i18n.borrow_mut().tr(MessageId::SessionsUntitled, &[]))
                }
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
    /// This tab's appearance as data.
    pub fn parts(&self) -> TabParts {
        let mut parts = TabParts::new(self.title(), self.decoration());
        parts.close_title = self.close_title();
        parts.accessibility = self.accessibility();
        parts
    }

    fn accessibility(&self) -> String {
        let title = self.title();
        let status = self
            .state
            .as_ref()
            .and_then(|state| {
                self.copy.map(|copy| {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr(octarium_ui_message::locale::runtime(state), &[])
                    })
                })
            })
            .unwrap_or_default();
        match self.copy {
            Some(copy) => copy.with(|i18n| {
                i18n.borrow_mut().tr(
                    MessageId::SessionsOpen,
                    &[
                        ("title", UiValue::Text(title)),
                        ("state", UiValue::Text(status)),
                    ],
                )
            }),
            None => title,
        }
    }

    fn decoration(&self) -> AnyElement {
        let agent = self.agent();
        let brand = |agent: Option<&'static AgentMark>| match agent {
            Some(mark) => brand::mark_icon(mark).into_element(),
            None => style::icon("message-square").into_element(),
        };
        match self.status {
            Some(status) => {
                octarium_ui_window::dock::marks::status_mark(status, brand(agent)).into_element()
            }
            None => brand(agent),
        }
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

/// What the window knows about sessions, for counting.
pub struct CloseSnapshot {
    pub states: Vec<RuntimeState>,
}
pub fn close_summary(
    snapshot: &CloseSnapshot,
) -> Option<octarium_ui_window::window::close::ClosePromptItem> {
    let count = snapshot
        .states
        .iter()
        .filter(|state| state.blocks_archive())
        .count();
    (count > 0).then(|| octarium_ui_window::window::close::ClosePromptItem {
        icon: "message-square",
        label: UiText::message(MessageId::WorkspaceCloseCountSessions)
            .with_arg("count", UiValue::Unsigned(count as u64)),
        danger: true,
    })
}

/// The schema of one saved Sessions tab payload.
pub const SAVED_SCHEMA: u32 = 1;

pub const KIND_ID: KindId = super::identity::KIND_ID;

/// A captured session rename: the admission facts the window must still see.
#[derive(Clone)]
pub struct RenameCapture {
    pub request: u64,
    pub service: octarium_api::ServiceId,
    pub session: octarium_api::SessionKey,
    pub opening_incarnation: u64,
    pub agent: String,
}

impl RenameCapture {
    /// The rename command this capture may still submit.
    pub fn command(&self, name: String) -> Result<octarium_api::Command, String> {
        if validate_session_title(&name).is_err() {
            return Err("Use a nonempty session name".into());
        }
        Ok(octarium_api::Command::RenameSession {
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
        scope: Option<(&octarium_api::ServiceId, &octarium_api::WorkspaceKey)>,
        rows: &[(&octarium_api::SessionKey, Option<u64>)],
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
        UiText::message(MessageId::SessionConfirmCloseTitle)
            .with_arg("title", UiValue::Text(title.to_owned())),
        UiText::message(MessageId::SessionConfirmCloseDetail),
    )
    .with_confirm_label(UiText::message(MessageId::NoticeStopAndClose))
    .with_danger(true)
    .with_icon("message-square")
}

#[cfg(test)]
mod tests;
