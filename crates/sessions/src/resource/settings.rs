//! Confirmed runtime selection is independent of recorded history markers.
use std::time::Instant;

use octarium_agent_protocol::{
    AvailableModel, ModelIdentity, RecordedSelection, SessionSelection as SelectionSnapshot,
    ThinkingLevel,
};
use octarium_domain::session::settings::{SessionOption, SessionOptionChange};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsIntent {
    Refresh,
    Model(ModelIdentity),
    Thinking(ThinkingLevel),
    Retry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsStage {
    Loading,
    Setting,
    Synchronizing,
}

#[derive(Clone, Debug)]
pub struct SettingsOperation {
    /// Only a correlated, settled setter may update durable preferences.
    pub setter: Option<octarium_agent_protocol::SessionIntent>,
    pub stage: SettingsStage,
    pub deadline: Instant,
    pub state_done: bool,
    pub levels_done: bool,
    pub history_done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsFailureKind {
    Read,
    Rejected,
    Sync,
    UnknownOutcome,
    Busy,
}

#[derive(Clone, Debug)]
pub struct SettingsFailure {
    pub kind: SettingsFailureKind,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct DeferredSettingsRead {
    pub lease: octarium_api::identity::RuntimeLease,
    pub context: u64,
    pub deadline: Instant,
    pub command: octarium_agent_protocol::SessionIntent,
    pub bootstrap: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SessionSettings {
    pub bootstrap_read: Option<(u64, u64, String)>,
    pub unsent_reads: Vec<DeferredSettingsRead>,
    pub context: u64,
    pub confirmed: Option<SelectionSnapshot>,
    pub runtime_confirmed: bool,
    /// Only a fully settled correlated selection/levels operation (and history
    /// when attachment explicitly requires it) sets
    /// this generation-local admission fact. Notifications never do.
    pub synchronized: bool,
    /// Tab choices retained independently of observed runtime defaults. Only correlated runtime reads confirm a runtime.
    pub local: Option<SelectionSnapshot>,
    pub local_explicit: bool,
    pub recorded: Option<RecordedSelection>,
    pub local_capabilities: Vec<octarium_agent_protocol::ModelCapabilities>,
    pub local_default: Option<octarium_agent_protocol::ModelDefaults>,
    pub models: Vec<AvailableModel>,
    pub levels: Vec<ThinkingLevel>,
    pub levels_model: Option<ModelIdentity>,
    /// Offline advertised session controls (permission/mode/provider options).
    pub catalog_options: Vec<SessionOption>,
    /// Explicit options to apply on the next launch.
    pub local_options: Vec<SessionOptionChange>,
    pub operation: Option<SettingsOperation>,
    pub failure: Option<SettingsFailure>,
    /// Only the explicitly requested recovery of this exact settings context
    /// may clear a settled uncertain setter outcome.
    pub(crate) recovery_context: Option<u64>,
    pub catalog_loading: bool,
    pub catalog_error: Option<String>,
    pub catalog_loaded: bool,
}

impl SessionSettings {
    pub fn displayed(&self) -> Option<&SelectionSnapshot> {
        if self.runtime_confirmed {
            self.confirmed.as_ref()
        } else {
            self.local.as_ref()
        }
    }

    pub fn recorded_model(&self) -> Option<&ModelIdentity> {
        octarium_agent_protocol::ModelCatalog::recorded_identity(
            &self.local_capabilities,
            self.recorded.as_ref(),
        )
    }

    pub fn composer_settings(&self) -> octarium_store::persistence::SessionComposerSettings {
        let local = self.local.as_ref().filter(|_| self.local_explicit);
        octarium_store::persistence::SessionComposerSettings {
            model: local
                .and_then(|s| s.model.as_ref())
                .map(AvailableModel::identity),
            thinking: local.and_then(|s| s.thinking_level.clone()),
            options: self.local_options.clone(),
        }
    }

    pub fn startup_selection(&self) -> RecordedSelection {
        let explicit_options = self.local_options.clone();
        // Session-only observations are not an offline launch selection. Their
        // opaque values must be rediscovered in a new connection, never replayed.
        // Explicit user-selected draft options are intent, not history, and may launch.
        let selection = if self.local_explicit {
            self.local.as_ref()
        } else {
            self.displayed()
        };
        if selection.is_some_and(|selection| selection.settings.is_some()) {
            return RecordedSelection {
                options: explicit_options,
                ..RecordedSelection::default()
            };
        }
        if let Some(displayed) = selection {
            return RecordedSelection {
                model: displayed.model.as_ref().map(AvailableModel::identity),
                thinking: displayed.thinking_level.clone(),
                options: explicit_options,
                ..RecordedSelection::default()
            };
        }
        if self.catalog_error.is_some() {
            // Without catalog facts, the agent must resolve saved virtual routing and
            // fallback parameters when it opens the actual runtime.
            return RecordedSelection {
                options: explicit_options,
                ..RecordedSelection::default()
            };
        }
        let mut recorded = self.recorded.clone().unwrap_or_default();
        recorded.options = explicit_options;
        recorded
    }

    pub fn set_local_option(&mut self, change: SessionOptionChange) -> Result<(), String> {
        let advertised = self
            .catalog_options
            .iter()
            .any(|option| option.id == change.id && option.accepts(&change.value));
        if !advertised {
            return Err("Session option is not advertised by this agent".into());
        }
        self.remember_option(change);
        Ok(())
    }

    fn remember_option(&mut self, change: SessionOptionChange) {
        if let Some(existing) = self
            .local_options
            .iter_mut()
            .find(|current| current.id == change.id)
        {
            existing.value = change.value;
        } else {
            self.local_options.push(change);
        }
    }

    pub fn sync_local_levels(&mut self) {
        let model = self
            .local
            .as_ref()
            .and_then(|s| s.model.as_ref())
            .map(AvailableModel::identity);
        self.levels = self
            .local_capabilities
            .iter()
            .find(|c| Some(&c.model) == model.as_ref())
            .map(|c| c.levels.clone())
            .unwrap_or_default();
        self.levels_model = model;
    }

    pub fn begin(&mut self, stage: SettingsStage, now: Instant) -> u64 {
        self.bootstrap_read = None;
        self.unsent_reads.clear();
        self.context = self.context.wrapping_add(1).max(1);
        if !self.uncertain() {
            self.failure = None;
        }
        self.recovery_context = None;
        self.operation = Some(SettingsOperation {
            setter: None,
            stage,
            deadline: now + std::time::Duration::from_secs(30),
            state_done: false,
            levels_done: false,
            // History has its own read lane. Attachment bootstrap explicitly
            // opts into its first-history fence; ordinary settings never do.
            history_done: true,
        });
        self.context
    }
    pub fn fail(&mut self, kind: SettingsFailureKind, detail: impl Into<String>) {
        self.bootstrap_read = None;
        self.unsent_reads.clear();
        self.operation = None;
        self.catalog_loading = false;
        self.recovery_context = None;
        self.synchronized = false;
        if !self.uncertain() {
            self.failure = Some(SettingsFailure {
                kind,
                detail: detail.into(),
            });
        }
    }
    pub fn uncertain(&self) -> bool {
        self.failure.as_ref().is_some_and(|failure| {
            matches!(
                failure.kind,
                SettingsFailureKind::Sync | SettingsFailureKind::UnknownOutcome
            )
        })
    }
    pub fn arm_explicit_recovery(&mut self) {
        if self.uncertain() && self.operation.is_some() {
            self.recovery_context = Some(self.context);
        }
    }
    pub fn finish_explicit_recovery(&mut self) {
        if self.recovery_context == Some(self.context)
            && self
                .confirmed
                .as_ref()
                .and_then(|selection| selection.settings.as_ref())
                .is_none_or(|facts| facts.can_resolve_uncertainty)
        {
            self.failure = None;
            self.recovery_context = None;
        }
    }
    /// Returns true when a successful setter has a matching authoritative
    /// readback and the owner should persist the new choices.
    pub fn finish_if_ready(&mut self) -> bool {
        if self
            .operation
            .as_ref()
            .is_some_and(|op| op.state_done && op.levels_done && op.history_done)
        {
            self.finish_explicit_recovery();
            self.synchronized = self.runtime_confirmed && self.failure.is_none();
            let setter = self.operation.take().and_then(|op| op.setter);
            self.bootstrap_read = None;
            self.unsent_reads.clear();
            if self.synchronized
                && let Some(setter) = setter
            {
                return self.remember_confirmed(setter);
            }
        }
        false
    }

    fn remember_confirmed(&mut self, setter: octarium_agent_protocol::SessionIntent) -> bool {
        use octarium_agent_protocol::SessionIntent;
        let Some(selection) = self.confirmed.as_ref() else {
            return false;
        };
        match setter {
            SessionIntent::SetOption(change) => {
                if !selection.settings.as_ref().is_some_and(|facts| {
                    facts
                        .options
                        .iter()
                        .any(|o| o.id == change.id && o.current == change.value)
                }) {
                    return false;
                }
                self.remember_option(change);
                return true;
            }
            SessionIntent::SetModel { model }
                if selection
                    .model
                    .as_ref()
                    .is_some_and(|m| m.identity() == model) => {}
            SessionIntent::SetThinking { level }
                if selection.thinking_level.as_ref() == Some(&level) => {}
            _ => return false,
        }
        // The level belongs to this model. Never retain the runtime's revision,
        // activity flags or discovered controls as offline authority.
        self.local = Some(SelectionSnapshot {
            session_id: selection.session_id.clone(),
            model: selection.model.clone(),
            thinking_level: selection.thinking_level.clone(),
            ..Default::default()
        });
        self.local_explicit = true;
        true
    }

    /// Revisions are scoped to the currently confirmed runtime. Equal snapshots
    /// are harmless for correlated reads; unsolicited duplicates are ignored.
    pub fn accepts_selection(&self, selection: &SelectionSnapshot, unsolicited: bool) -> bool {
        if !self.runtime_confirmed {
            return true;
        }
        match (
            self.confirmed
                .as_ref()
                .and_then(|current| current.settings.as_ref()),
            selection.settings.as_ref(),
        ) {
            (Some(current), Some(next)) => {
                next.revision > current.revision
                    || (!unsolicited && next.revision == current.revision)
            }
            (Some(_), None) => false,
            _ => true,
        }
    }

    /// Installs a single complete discovered observation. Does not acknowledge a
    /// command, finish an operation, infer idleness or discharge uncertainty.
    pub fn observe_selection(&mut self, selection: SelectionSnapshot) {
        if let Some(facts) = &selection.settings {
            self.models = facts.models.clone();
            self.levels = facts.thinking_levels.clone();
            self.levels_model = selection.model.as_ref().map(AvailableModel::identity);
            self.catalog_loaded = true;
            self.catalog_loading = false;
            self.catalog_error = None;
        }
        self.confirmed = Some(selection);
        self.runtime_confirmed = true;
    }

    pub fn invalidate_runtime(&mut self) {
        self.bootstrap_read = None;
        self.unsent_reads.clear();
        if self.runtime_confirmed && !self.local_explicit {
            self.local = self.confirmed.clone();
        }
        self.runtime_confirmed = false;
        self.synchronized = false;
        if let Some(op) = &self.operation {
            let kind = match op.stage {
                SettingsStage::Setting => SettingsFailureKind::UnknownOutcome,
                SettingsStage::Synchronizing => SettingsFailureKind::Sync,
                SettingsStage::Loading => SettingsFailureKind::Read,
            };
            self.fail(kind, "Agent runtime ended");
        }
        self.context = self.context.wrapping_add(1).max(1);
        self.levels.clear();
        self.levels_model = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{SessionSettings, SettingsFailureKind, SettingsStage};
    #[test]
    fn only_successful_explicit_current_context_recovers_uncertain_failure() {
        for kind in [
            SettingsFailureKind::Sync,
            SettingsFailureKind::UnknownOutcome,
        ] {
            let mut s = SessionSettings::default();
            s.fail(kind.clone(), "original accepted setter provenance");
            s.begin(SettingsStage::Synchronizing, Instant::now());
            s.arm_explicit_recovery();
            assert_eq!(s.failure.as_ref().unwrap().kind, kind);
            s.fail(SettingsFailureKind::Read, "failed recovery read");
            assert_eq!(
                s.failure.as_ref().unwrap().detail,
                "original accepted setter provenance"
            );
            // A background operation is not authorized to discharge recovery.
            s.begin(SettingsStage::Synchronizing, Instant::now());
            let op = s.operation.as_mut().unwrap();
            op.state_done = true;
            op.levels_done = true;
            op.history_done = true;
            s.finish_if_ready();
            assert!(s.uncertain());
            s.begin(SettingsStage::Synchronizing, Instant::now());
            s.arm_explicit_recovery();
            let op = s.operation.as_mut().unwrap();
            op.state_done = true;
            assert!(
                op.history_done,
                "ordinary recovery does not wait for history"
            );
            s.finish_if_ready();
            assert!(s.uncertain());
            s.operation.as_mut().unwrap().levels_done = true;
            s.finish_if_ready();
            assert!(s.failure.is_none());
            assert!(s.recovery_context.is_none());
        }
    }
    #[test]
    fn attachment_synchronization_accounts_for_all_three_outcomes_and_exit_is_honest() {
        let mut s = SessionSettings::default();
        let first = s.begin(SettingsStage::Synchronizing, Instant::now());
        let op = s.operation.as_mut().unwrap();
        op.history_done = false; // Attachment explicitly requests the history fence.
        op.state_done = true;
        s.finish_if_ready();
        assert!(s.operation.is_some());
        s.operation.as_mut().unwrap().history_done = true;
        s.finish_if_ready();
        assert!(s.operation.is_some());
        s.operation.as_mut().unwrap().levels_done = true;
        s.finish_if_ready();
        assert!(s.operation.is_none());
        assert!(s.begin(SettingsStage::Setting, Instant::now()) > first);
        s.runtime_confirmed = true;
        s.invalidate_runtime();
        assert!(!s.runtime_confirmed);
        assert!(s.operation.is_none());
        assert_eq!(s.failure.unwrap().kind, SettingsFailureKind::UnknownOutcome);
    }

    #[test]
    fn startup_keeps_the_resolved_snapshot_without_restoring_unavailable_recorded_fields() {
        let s = SessionSettings {
            recorded: Some(octarium_agent_protocol::RecordedSelection {
                model: Some(octarium_agent_protocol::ModelIdentity {
                    provider: "removed".into(),
                    id: "old".into(),
                }),
                thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
                ..Default::default()
            }),
            local: Some(
                crate::test_support::decode_agent_selection(serde_json::json!({"sessionId":"s"}))
                    .unwrap(),
            ),
            ..Default::default()
        };
        let selected = s.startup_selection();
        assert!(selected.model.is_none());
        assert!(selected.thinking.is_none());
    }

    fn discovered(revision: u64, model: &str) -> octarium_agent_protocol::SessionSelection {
        let model = octarium_agent_protocol::AvailableModel {
            provider: "session-only".into(),
            id: model.into(),
            name: model.into(),
            reasoning: true,
            metadata: Default::default(),
        };
        octarium_agent_protocol::SessionSelection {
            session_id: "remote".into(),
            model: Some(model.clone()),
            thinking_level: Some(octarium_agent_protocol::ThinkingLevel::from(
                "opaque-effort".to_string(),
            )),
            settings: Some(
                octarium_agent_protocol::SessionSettingsFacts::discovered(
                    revision,
                    vec![model],
                    true,
                    true,
                )
                .with_thinking_levels(vec![
                    octarium_agent_protocol::ThinkingLevel::from("opaque-effort".to_string()),
                ]),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn only_matching_setter_readback_retains_an_option_after_runtime_exit() {
        use octarium_agent_protocol::SessionIntent;
        use octarium_domain::session::settings::{SessionOption, SessionOptionChange};

        let mut settings = SessionSettings::default();
        let change = SessionOptionChange::new("fast", "true");
        for (revision, setter, current, expected) in [
            (1, false, true, false),
            (2, true, false, false),
            (3, true, true, true),
            (4, false, false, false),
        ] {
            let mut selection = discovered(revision, "new");
            selection.settings.as_mut().unwrap().options =
                vec![SessionOption::boolean("fast", "Fast", current)];
            settings.begin(SettingsStage::Synchronizing, Instant::now());
            settings.observe_selection(selection);
            let operation = settings.operation.as_mut().unwrap();
            operation.setter = setter.then(|| SessionIntent::SetOption(change.clone()));
            operation.state_done = true;
            assert!(!settings.finish_if_ready());
            settings.operation.as_mut().unwrap().levels_done = true;
            assert_eq!(settings.finish_if_ready(), expected);
            assert_eq!(
                settings.composer_settings().options.is_empty(),
                revision < 3
            );
        }
        settings.invalidate_runtime();
        assert_eq!(settings.startup_selection().options, vec![change]);
        assert!(settings.composer_settings().model.is_none());
    }

    #[test]
    fn discovered_observations_replace_atomically_without_settlement_or_recovery() {
        let mut settings = SessionSettings::default();
        settings.fail(
            SettingsFailureKind::UnknownOutcome,
            "setter outcome unknown",
        );
        settings.begin(SettingsStage::Synchronizing, Instant::now());
        settings.arm_explicit_recovery();
        let current = discovered(4, "new");
        assert!(settings.accepts_selection(&current, true));
        settings.observe_selection(current.clone());
        assert_eq!(settings.models[0].id, "new");
        assert_eq!(settings.levels[0].as_str(), "opaque-effort");
        assert!(settings.catalog_loaded);
        assert!(settings.operation.is_some());
        assert!(settings.uncertain());
        assert!(!settings.accepts_selection(&discovered(3, "old"), false));
        assert!(!settings.accepts_selection(&current, true));
        assert!(settings.accepts_selection(&current, false));
        let operation = settings.operation.as_mut().unwrap();
        operation.state_done = true;
        operation.levels_done = true;
        operation.history_done = true;
        settings.finish_if_ready();
        assert!(settings.operation.is_none());
        assert!(
            settings.uncertain(),
            "cached discovery cannot discharge an unknown remote effect"
        );
        assert!(
            settings.startup_selection().is_empty(),
            "session-only opaque choices are not launch defaults"
        );
        settings.invalidate_runtime();
        assert!(settings.startup_selection().is_empty());
    }

    #[test]
    fn unreadable_catalog_leaves_saved_startup_resolution_to_pi() {
        let mut s = SessionSettings {
            recorded: Some(octarium_agent_protocol::RecordedSelection {
                model: Some(octarium_agent_protocol::ModelIdentity {
                    provider: "physical".into(),
                    id: "answer".into(),
                }),
                preceding_model_change: Some(octarium_agent_protocol::ModelIdentity {
                    provider: "router".into(),
                    id: "auto".into(),
                }),
                thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
                has_messages: true,
                options: Vec::new(),
            }),
            catalog_error: Some("settings could not be read".into()),
            ..Default::default()
        };
        let selected = s.startup_selection();
        assert!(selected.model.is_none());
        assert!(selected.thinking.is_none());
        s.local = Some(crate::test_support::decode_agent_selection(serde_json::json!({
            "sessionId":"s","model":{"provider":"chosen","id":"local","name":"Local","reasoning":true},
            "thinkingLevel":"max"
        })).unwrap());
        let selected = s.startup_selection();
        assert_eq!(selected.model.unwrap().id, "local");
        assert_eq!(
            selected.thinking,
            Some(octarium_agent_protocol::ThinkingLevel::Max)
        );
    }
}
