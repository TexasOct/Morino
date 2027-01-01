use std::{cmp::Reverse, collections::HashMap, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};

use super::{identity::SessionId, message::NormalizedMessage};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeState {
    #[default]
    Dormant,
    Starting,
    Idle,
    Running,
    WaitingForInput,
    Retrying,
    Compacting,
    Stopping,
    Crashed {
        reason: String,
    },
}

impl RuntimeState {
    pub fn blocks_archive(&self) -> bool {
        matches!(
            self,
            Self::Starting
                | Self::Running
                | Self::WaitingForInput
                | Self::Retrying
                | Self::Compacting
                | Self::Stopping
        )
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Dormant => "idle",
            Self::Starting => "starting",
            Self::Idle => "ready",
            Self::Running => "running",
            Self::WaitingForInput => "waiting",
            Self::Retrying => "retrying",
            Self::Compacting => "compacting",
            Self::Stopping => "stopping",
            Self::Crashed { .. } => "crashed",
        }
    }
}

/// Origin of a durable automatic session name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionAutoNameProvenance {
    HostAgent,
    FirstUserText,
}

/// Persisted automatic session name, separate from user-owned title overrides.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionAutoName {
    pub name: String,
    pub provenance: SessionAutoNameProvenance,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: SessionId,
    pub session_file: Option<PathBuf>,
    pub workspace_root: PathBuf,
    pub name: Option<String>,
    pub name_display: Option<Arc<str>>,
    pub first_message: Option<Arc<str>>,
    pub last_activity: u64,
    pub runtime_state: RuntimeState,
    pub unread_activity: bool,
}

impl SessionSummary {
    #[cfg(test)]
    pub fn display_name(&self) -> &str {
        self.display_name_or("Untitled session")
    }

    pub fn display_name_or<'a>(&'a self, empty: &'a str) -> &'a str {
        self.name_display
            .as_deref()
            .or(self.name.as_deref())
            .or(self.first_message.as_deref())
            .unwrap_or(empty)
    }
}

/// JavaScript String.trim whitespace (NEL is deliberately excluded).
pub fn js_whitespace(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

pub fn display_title(text: &str) -> String {
    plain_title(&crate::display::user_title(text))
}

fn plain_title(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c <= '\u{001f}' || c == '\u{007f}' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_matches(js_whitespace)
        .to_owned()
}

pub fn explicit_name(name: Option<&str>) -> Option<String> {
    name.map(|s| s.trim_matches(js_whitespace))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub fn first_user_text(message: &NormalizedMessage) -> Option<String> {
    use super::message::{ContentBlock, MessageRole};
    if message.role != MessageRole::User || !message.title_eligible {
        return None;
    }
    let text = message
        .blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text(s) => Some(s.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

/// Display projection of the first user turn; never feeds provider/history content.
pub fn first_user_display_title(message: &NormalizedMessage) -> Option<String> {
    first_user_text(message)?;
    let text = message
        .blocks
        .iter()
        .filter_map(|block| match block {
            super::message::ContentBlock::Text(text) => Some(crate::display::user_title(text)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some(plain_title(&text))
}

#[derive(Clone, Debug, Default)]
pub struct SessionCatalog {
    pub sessions: HashMap<SessionId, SessionSummary>,
    pub active_order: Vec<SessionId>,
    pub archived: HashMap<SessionId, u64>,
    pub selected: Option<SessionId>,
}

impl SessionCatalog {
    pub fn merge_discovered(&mut self, discovered: impl IntoIterator<Item = SessionSummary>) {
        let mut new_ids = Vec::new();
        for session in discovered {
            let id = session.id.clone();
            let known = self.sessions.contains_key(&id)
                || self.active_order.contains(&id)
                || self.archived.contains_key(&id);
            if !known {
                new_ids.push((session.last_activity, id.clone()));
            }
            self.sessions.insert(id, session);
        }

        self.active_order
            .retain(|id| self.sessions.contains_key(id) && !self.archived.contains_key(id));
        new_ids.sort_by_key(|item| Reverse(item.0));
        for (_, id) in new_ids.into_iter().rev() {
            self.active_order.retain(|candidate| candidate != &id);
            self.active_order.insert(0, id);
        }

        if self
            .selected
            .as_ref()
            .is_none_or(|id| !self.sessions.contains_key(id))
        {
            self.selected = self.active_order.first().cloned();
        }
    }

    pub fn insert_new(&mut self, session: SessionSummary) {
        let id = session.id.clone();
        self.sessions.insert(id.clone(), session);
        self.archived.remove(&id);
        self.active_order.retain(|candidate| candidate != &id);
        self.active_order.insert(0, id.clone());
        self.selected = Some(id);
    }

    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from >= self.active_order.len() || to >= self.active_order.len() || from == to {
            return false;
        }
        let id = self.active_order.remove(from);
        self.active_order.insert(to, id);
        true
    }

    pub fn archive(&mut self, id: &SessionId, archived_at: u64) -> Result<(), &'static str> {
        let session = self.sessions.get(id).ok_or("session not found")?;
        if session.runtime_state.blocks_archive() {
            return Err("wait for the session to settle or abort it before archiving");
        }
        self.active_order.retain(|candidate| candidate != id);
        self.archived.insert(id.clone(), archived_at);
        if self.selected.as_ref() == Some(id) {
            self.selected = self.active_order.first().cloned();
        }
        Ok(())
    }

    pub fn restore(&mut self, id: &SessionId) -> bool {
        if self.archived.remove(id).is_none() || !self.sessions.contains_key(id) {
            return false;
        }
        self.active_order.retain(|candidate| candidate != id);
        self.active_order.insert(0, id.clone());
        self.selected = Some(id.clone());
        true
    }

    pub fn archived_order(&self) -> Vec<SessionId> {
        let mut archived: Vec<_> = self.archived.iter().collect();
        archived.sort_by(|left, right| right.1.cmp(left.1));
        archived.into_iter().map(|(id, _)| id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{RuntimeState, SessionCatalog, SessionSummary};
    use crate::session::identity::SessionId;

    fn summary(id: &str, activity: u64) -> SessionSummary {
        SessionSummary {
            id: SessionId::new(id),
            session_file: None,
            workspace_root: PathBuf::from("/tmp"),
            name: Some(id.into()),
            first_message: None,
            name_display: None,
            last_activity: activity,
            runtime_state: RuntimeState::Dormant,
            unread_activity: false,
        }
    }

    #[test]
    fn first_user_title_uses_normalized_content_and_explicit_fallback_eligibility() {
        use crate::session::message::{ContentBlock, MessageRole, NormalizedMessage};
        let mut message = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("  neutral title\n".into())],
            serde_json::json!({"speaker":"human","body":"not-a-pi-record"}),
        );
        assert_eq!(
            super::first_user_text(&message).as_deref(),
            Some("  neutral title\n")
        );
        assert_eq!(
            super::first_user_display_title(&message).as_deref(),
            Some("neutral title")
        );
        message.title_eligible = false;
        assert_eq!(
            super::first_user_text(&message),
            None,
            "summary fallback cannot win first-turn identity"
        );
        message.title_eligible = true;
        message.role = MessageRole::Assistant;
        assert_eq!(super::first_user_text(&message), None);
        message.role = MessageRole::User;
        message.blocks = vec![ContentBlock::Text("\t\n".into())];
        assert_eq!(
            super::first_user_display_title(&message).as_deref(),
            Some(""),
            "whitespace-only first turns remain qualifying"
        );
        message.blocks.clear();
        assert_eq!(super::first_user_text(&message), None);
    }

    #[test]
    fn session_catalog_merges_new_sessions_at_top_and_preserves_saved_order() {
        let mut catalog = SessionCatalog::default();
        catalog.merge_discovered([summary("a", 1), summary("b", 2)]);
        assert_eq!(
            catalog.active_order,
            vec![SessionId::new("b"), SessionId::new("a")]
        );
        assert!(catalog.reorder(0, 1));
        catalog.merge_discovered([summary("a", 3), summary("b", 2), summary("c", 4)]);
        assert_eq!(
            catalog.active_order,
            vec![
                SessionId::new("c"),
                SessionId::new("a"),
                SessionId::new("b")
            ]
        );
    }

    #[test]
    fn saved_order_survives_first_discovery_after_startup() {
        let mut catalog = SessionCatalog {
            active_order: vec![SessionId::new("a"), SessionId::new("b")],
            selected: Some(SessionId::new("a")),
            ..Default::default()
        };
        catalog.merge_discovered([summary("a", 1), summary("b", 20), summary("c", 30)]);
        assert_eq!(
            catalog.active_order,
            vec![
                SessionId::new("c"),
                SessionId::new("a"),
                SessionId::new("b")
            ]
        );
    }

    #[test]
    fn archive_guard_and_restore_follow_runtime_state() {
        let mut catalog = SessionCatalog::default();
        let mut active = summary("a", 1);
        active.runtime_state = RuntimeState::Running;
        catalog.insert_new(active);
        assert!(catalog.archive(&SessionId::new("a"), 10).is_err());
        catalog
            .sessions
            .get_mut(&SessionId::new("a"))
            .unwrap()
            .runtime_state = RuntimeState::Idle;
        assert!(catalog.archive(&SessionId::new("a"), 10).is_ok());
        assert!(catalog.restore(&SessionId::new("a")));
        assert_eq!(catalog.active_order.first(), Some(&SessionId::new("a")));
    }
}
