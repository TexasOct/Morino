//! Session plugin producer for host-delivered system notifications.
//!
//! DEPRECATED(notifications-legacy): client-side notification inference fallback
//! kept only for daemons that do not advertise `notifications.v1`. Remove once
//! pre-`notifications.v1` fallback support is retired.
//!
//! Watches multi-host `MemberInventorySnapshot` summaries (for task completed,
//! task failed, approval needed, and input needed across all workspaces and
//! remote hosts) plus the active workspace's live `SessionRow` stream (for
//! `RuntimeState::Crashed`), emitting localized intents into the host-owned
//! `SystemNotificationHandle`.

#![allow(deprecated)]

use std::collections::{HashMap, HashSet};

use morino_api::{
    BackendId, ServiceId, SessionKey, WorkspaceKey,
    observe::summary::{MemberSummary, TaskEvidence, Work},
};
use morino_domain::RuntimeState;
use morino_plugin_sdk::i18n::message::{PluginMessage, UiText, UiValue};
use morino_ui_core::runtime::scope::ScopeStamp;
use morino_ui_surface::plugin::{
    MemberInventorySnapshot, NotificationKind, NotificationLevel, NotificationTarget,
    SystemNotificationHandle, SystemNotificationIntent,
};

use crate::{i18n::SessionsMessage, reading::row::SessionRow, window::identity};

const PLUGIN_ID: &str = "sessions";

#[deprecated(
    note = "DEPRECATED(notifications-legacy): client-side notification inference fallback for daemons without notifications.v1"
)]
#[derive(Default)]
pub(crate) struct SessionNotificationProducer {
    baselined_epochs: HashMap<BackendId, u128>,
    prev_members: HashMap<SessionKey, MemberSummary>,
    active_permission_keys: HashMap<SessionKey, String>,
    active_input_keys: HashMap<SessionKey, String>,
    attention_seq: u64,
    baselined_runtime_scope: Option<(u64, ServiceId, WorkspaceKey)>,
    prev_runtime_states: HashMap<SessionKey, (Option<u64>, RuntimeState)>,
}

impl SessionNotificationProducer {
    fn next_attention_key(&mut self, prefix: &str, session: &SessionKey, epoch: u128) -> String {
        self.attention_seq = self.attention_seq.wrapping_add(1);
        format!(
            "{prefix}:{}:{epoch}:{}",
            session.session.0, self.attention_seq
        )
    }

    fn resolve_session_attention(
        &mut self,
        session: &SessionKey,
        handle: &SystemNotificationHandle,
    ) {
        if let Some(key) = self.active_permission_keys.remove(session) {
            handle.resolve(PLUGIN_ID, key);
        }
        if let Some(key) = self.active_input_keys.remove(session) {
            handle.resolve(PLUGIN_ID, key);
        }
    }

    fn resolve_labels(
        session: &SessionKey,
        workspace_title: Option<&str>,
        title_lookup: &dyn Fn(&SessionKey) -> Option<String>,
    ) -> (Option<String>, String) {
        let workspace_label = workspace_title
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| session.workspace.workspace.as_str())
            .to_owned();
        let session_label = title_lookup(session)
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty() && text != session.session.0.as_str());
        (session_label, workspace_label)
    }

    fn build_completed_preview_title(
        session: &SessionKey,
        workspace_title: Option<&str>,
        title_lookup: &dyn Fn(&SessionKey) -> Option<String>,
    ) -> UiText {
        let (session_label, workspace_label) =
            Self::resolve_labels(session, workspace_title, title_lookup);
        match session_label {
            Some(label) => SessionsMessage::SessionSystemNoticeCompletedSessionTitle
                .ui_text()
                .with_arg("session", UiValue::Text(label)),
            None => SessionsMessage::SessionSystemNoticeCompletedWorkspaceTitle
                .ui_text()
                .with_arg("workspace", UiValue::Text(workspace_label)),
        }
    }

    fn build_body(
        session: &SessionKey,
        workspace_title: Option<&str>,
        title_lookup: &dyn Fn(&SessionKey) -> Option<String>,
        with_session: SessionsMessage,
        workspace_only: SessionsMessage,
    ) -> UiText {
        let (session_label, workspace_label) =
            Self::resolve_labels(session, workspace_title, title_lookup);
        match session_label {
            Some(label) => with_session
                .ui_text()
                .with_arg("session", UiValue::Text(label))
                .with_arg("workspace", UiValue::Text(workspace_label)),
            None => workspace_only
                .ui_text()
                .with_arg("workspace", UiValue::Text(workspace_label)),
        }
    }

    fn raise_session_notice(
        handle: &SystemNotificationHandle,
        session: &SessionKey,
        dedupe_key: String,
        title: UiText,
        body: UiText,
        level: NotificationLevel,
        kind: NotificationKind,
    ) {
        handle.raise(SystemNotificationIntent {
            plugin_id: PLUGIN_ID.to_owned(),
            dedupe_key,
            title,
            body,
            level,
            kind,
            target: NotificationTarget::Panel {
                workspace: session.workspace.clone(),
                resource: identity::resource(session),
            },
        });
    }

    /// Reconciles one multi-host member inventory update and emits/resolves
    /// system notifications for transitions occurring after baseline.
    pub(crate) fn observe_inventory(
        &mut self,
        inventory: &MemberInventorySnapshot,
        title_lookup: &dyn Fn(&SessionKey) -> Option<String>,
        handle: &SystemNotificationHandle,
    ) {
        for backend in inventory.authoritative_notification_backends.iter() {
            self.forget_backend(backend, handle);
        }
        let live_backends: Vec<BackendId> = inventory
            .live_backends
            .iter()
            .filter(|backend| !inventory.authoritative_notification_backends.contains(*backend))
            .cloned()
            .collect();
        for backend in live_backends {
            let epoch = inventory.service_epochs.get(&backend).copied().unwrap_or(0);
            let current_entries: Vec<(SessionKey, MemberSummary)> = inventory
                .summaries
                .iter()
                .filter(|(key, _)| key.workspace.backend == backend)
                .map(|(key, summary)| (key.clone(), summary.clone()))
                .collect();

            if self.baselined_epochs.get(&backend) != Some(&epoch) {
                let stale_sessions: Vec<SessionKey> = self
                    .prev_members
                    .keys()
                    .filter(|key| key.workspace.backend == backend)
                    .cloned()
                    .collect();
                for session in stale_sessions {
                    self.resolve_session_attention(&session, handle);
                    self.prev_members.remove(&session);
                }
                for (session, summary) in current_entries {
                    self.prev_members.insert(session, summary);
                }
                self.baselined_epochs.insert(backend, epoch);
                continue;
            }

            let mut current_keys = HashSet::with_capacity(current_entries.len());
            for (session, summary) in current_entries {
                current_keys.insert(session.clone());
                let prev = self.prev_members.get(&session).cloned();
                let workspace_title = inventory
                    .workspace_titles
                    .get(&session.workspace)
                    .map(String::as_str);

                if let Work::Task {
                    runtime_generation,
                    task_generation,
                    evidence,
                } = summary.work
                {
                    let same_prev_evidence = matches!(
                        prev.as_ref().map(|p| p.work),
                        Some(Work::Task {
                            runtime_generation: prev_rt,
                            task_generation: prev_tg,
                            evidence: prev_ev,
                        }) if prev_rt == runtime_generation
                            && prev_tg == task_generation
                            && prev_ev == evidence
                    );
                    if !same_prev_evidence {
                        match evidence {
                            TaskEvidence::Succeeded => {
                                let preview = summary
                                    .outcome_preview
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|text| !text.is_empty());
                                let (title, body) = match preview {
                                    Some(text) => (
                                        Self::build_completed_preview_title(
                                            &session,
                                            workspace_title,
                                            title_lookup,
                                        ),
                                        UiText::verbatim(text),
                                    ),
                                    None => (
                                        SessionsMessage::SessionSystemNoticeCompletedTitle
                                            .ui_text(),
                                        Self::build_body(
                                            &session,
                                            workspace_title,
                                            title_lookup,
                                            SessionsMessage::SessionSystemNoticeCompletedBody,
                                            SessionsMessage::SessionSystemNoticeCompletedWorkspaceBody,
                                        ),
                                    ),
                                };
                                Self::raise_session_notice(
                                    handle,
                                    &session,
                                    format!(
                                        "work:{}:{epoch}:{runtime_generation}:{task_generation}",
                                        session.session.0
                                    ),
                                    title,
                                    body,
                                    NotificationLevel::Success,
                                    NotificationKind::Event,
                                );
                            }
                            TaskEvidence::Failed => {
                                let body = Self::build_body(
                                    &session,
                                    workspace_title,
                                    title_lookup,
                                    SessionsMessage::SessionSystemNoticeFailedBody,
                                    SessionsMessage::SessionSystemNoticeFailedWorkspaceBody,
                                );
                                Self::raise_session_notice(
                                    handle,
                                    &session,
                                    format!(
                                        "work:{}:{epoch}:{runtime_generation}:{task_generation}",
                                        session.session.0
                                    ),
                                    SessionsMessage::SessionSystemNoticeFailedTitle.ui_text(),
                                    body,
                                    NotificationLevel::Error,
                                    NotificationKind::Event,
                                );
                            }
                            TaskEvidence::Running
                            | TaskEvidence::Interrupted
                            | TaskEvidence::Unknown => {}
                        }
                    }
                }

                let was_perm = prev.as_ref().is_some_and(|p| p.attention.permission);
                let now_perm = summary.attention.permission;
                if !was_perm && now_perm {
                    let dedupe = self.next_attention_key("permission", &session, epoch);
                    self.active_permission_keys
                        .insert(session.clone(), dedupe.clone());
                    let body = Self::build_body(
                        &session,
                        workspace_title,
                        title_lookup,
                        SessionsMessage::SessionSystemNoticeApprovalBody,
                        SessionsMessage::SessionSystemNoticeApprovalWorkspaceBody,
                    );
                    Self::raise_session_notice(
                        handle,
                        &session,
                        dedupe,
                        SessionsMessage::SessionSystemNoticeApprovalTitle.ui_text(),
                        body,
                        NotificationLevel::Warning,
                        NotificationKind::Task,
                    );
                } else if was_perm
                    && !now_perm
                    && let Some(old_key) = self.active_permission_keys.remove(&session)
                {
                    handle.resolve(PLUGIN_ID, old_key);
                }

                let was_input = prev
                    .as_ref()
                    .is_some_and(|p| p.attention.input && !p.attention.permission);
                let now_input = summary.attention.input && !summary.attention.permission;
                if !was_input && now_input {
                    let dedupe = self.next_attention_key("input", &session, epoch);
                    self.active_input_keys
                        .insert(session.clone(), dedupe.clone());
                    let body = Self::build_body(
                        &session,
                        workspace_title,
                        title_lookup,
                        SessionsMessage::SessionSystemNoticeInputBody,
                        SessionsMessage::SessionSystemNoticeInputWorkspaceBody,
                    );
                    Self::raise_session_notice(
                        handle,
                        &session,
                        dedupe,
                        SessionsMessage::SessionSystemNoticeInputTitle.ui_text(),
                        body,
                        NotificationLevel::Warning,
                        NotificationKind::Task,
                    );
                } else if was_input
                    && !now_input
                    && let Some(old_key) = self.active_input_keys.remove(&session)
                {
                    handle.resolve(PLUGIN_ID, old_key);
                }

                self.prev_members.insert(session, summary);
            }

            let removed_sessions: Vec<SessionKey> = self
                .prev_members
                .keys()
                .filter(|key| key.workspace.backend == backend && !current_keys.contains(*key))
                .cloned()
                .collect();
            for session in removed_sessions {
                self.resolve_session_attention(&session, handle);
                self.prev_members.remove(&session);
            }
        }
    }

    fn forget_backend(&mut self, backend: &BackendId, handle: &SystemNotificationHandle) {
        self.baselined_epochs.remove(backend);
        let stale_sessions: Vec<SessionKey> = self
            .prev_members
            .keys()
            .filter(|key| &key.workspace.backend == backend)
            .cloned()
            .collect();
        for session in stale_sessions {
            self.resolve_session_attention(&session, handle);
            self.prev_members.remove(&session);
        }
        let stale_perm: Vec<SessionKey> = self
            .active_permission_keys
            .keys()
            .filter(|key| &key.workspace.backend == backend)
            .cloned()
            .collect();
        for session in stale_perm {
            if let Some(key) = self.active_permission_keys.remove(&session) {
                handle.resolve(PLUGIN_ID, key);
            }
        }
        let stale_input: Vec<SessionKey> = self
            .active_input_keys
            .keys()
            .filter(|key| &key.workspace.backend == backend)
            .cloned()
            .collect();
        for session in stale_input {
            if let Some(key) = self.active_input_keys.remove(&session) {
                handle.resolve(PLUGIN_ID, key);
            }
        }
        if self
            .baselined_runtime_scope
            .as_ref()
            .is_some_and(|(_, service, _)| &service.backend == backend)
        {
            self.baselined_runtime_scope = None;
            self.prev_runtime_states.clear();
        }
    }

    /// Watches the active workspace's live session rows for transitions into
    /// `RuntimeState::Crashed`.
    pub(crate) fn observe_active_rows(
        &mut self,
        scope: &ScopeStamp,
        snapshot_ready: bool,
        rows: &[SessionRow],
        authoritative_backends: &HashSet<BackendId>,
        title_lookup: &dyn Fn(&SessionKey) -> Option<String>,
        workspace_title: Option<&str>,
        handle: &SystemNotificationHandle,
    ) {
        let (Some(service), Some(workspace)) = (scope.service.as_ref(), scope.workspace.as_ref())
        else {
            self.baselined_runtime_scope = None;
            self.prev_runtime_states.clear();
            return;
        };
        if authoritative_backends.contains(&service.backend) {
            self.baselined_runtime_scope = None;
            self.prev_runtime_states.clear();
            return;
        }
        if !snapshot_ready {
            self.baselined_runtime_scope = None;
            self.prev_runtime_states.clear();
            return;
        }

        let scope_key = (scope.request, service.clone(), workspace.clone());
        let mut next_states = HashMap::with_capacity(rows.len());
        if self.baselined_runtime_scope.as_ref() != Some(&scope_key) {
            for row in rows {
                next_states.insert(row.key.clone(), (row.incarnation, row.state.clone()));
            }
            self.baselined_runtime_scope = Some(scope_key);
            self.prev_runtime_states = next_states;
            return;
        }

        for row in rows {
            if matches!(row.state, RuntimeState::Crashed { .. }) {
                let already_crashed = self.prev_runtime_states.get(&row.key).is_some_and(
                    |(prev_incarnation, prev_state)| {
                        matches!(prev_state, RuntimeState::Crashed { .. })
                            && *prev_incarnation == row.incarnation
                    },
                );
                if !already_crashed {
                    let body = Self::build_body(
                        &row.key,
                        workspace_title,
                        title_lookup,
                        SessionsMessage::SessionSystemNoticeCrashedBody,
                        SessionsMessage::SessionSystemNoticeCrashedWorkspaceBody,
                    );
                    Self::raise_session_notice(
                        handle,
                        &row.key,
                        format!(
                            "crash:{}:{}:{}",
                            row.key.session.0,
                            service.epoch,
                            row.incarnation.unwrap_or(0)
                        ),
                        SessionsMessage::SessionSystemNoticeCrashedTitle.ui_text(),
                        body,
                        NotificationLevel::Error,
                        NotificationKind::Event,
                    );
                }
            }
            next_states.insert(row.key.clone(), (row.incarnation, row.state.clone()));
        }
        self.prev_runtime_states = next_states;
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU64, sync::Arc};

    use morino_api::observe::summary::Attention;
    use morino_domain::{SessionId, workspace::WorkspaceId};
    use morino_ui_surface::plugin::SystemNotificationCommand;

    use super::*;

    fn nz(n: u64) -> NonZeroU64 {
        NonZeroU64::new(n).unwrap()
    }

    fn session(backend: &str, ws: &str, id: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse(backend).unwrap(),
                workspace: WorkspaceId::parse(ws).unwrap(),
            },
            session: SessionId::new(id),
        }
    }

    fn summary(key: SessionKey, work: Work, permission: bool, input: bool) -> MemberSummary {
        summary_with_preview(key, work, permission, input, None)
    }

    fn summary_with_preview(
        key: SessionKey,
        work: Work,
        permission: bool,
        input: bool,
        outcome_preview: Option<&str>,
    ) -> MemberSummary {
        MemberSummary {
            session: key,
            membership_epoch: nz(1),
            work,
            attention: Attention { permission, input },
            outcome_preview: outcome_preview.map(str::to_owned),
        }
    }

    fn inventory(
        backend: &str,
        epoch: u128,
        entries: Vec<MemberSummary>,
    ) -> MemberInventorySnapshot {
        let b = BackendId::parse(backend).unwrap();
        let workspace_titles = entries
            .iter()
            .map(|entry| (entry.session.workspace.clone(), "Alpha".to_owned()))
            .collect();
        MemberInventorySnapshot {
            summaries: Arc::new(
                entries
                    .into_iter()
                    .map(|entry| (entry.session.clone(), entry))
                    .collect(),
            ),
            live_backends: Arc::new([b.clone()].into_iter().collect()),
            authoritative_notification_backends: Arc::default(),
            service_epochs: Arc::new([(b, epoch)].into_iter().collect()),
            workspace_titles: Arc::new(workspace_titles),
        }
    }

    #[test]
    fn baseline_stays_silent_and_transitions_emit_expected_events_and_resolves() {
        let mut producer = SessionNotificationProducer::default();
        let handle = SystemNotificationHandle::new();
        let s1 = session("b1", "ws1", "sess-1");
        let s2 = session("b1", "ws1", "sess-2");
        let titles = |key: &SessionKey| {
            if key == &s1 {
                Some("Refactor auth".to_owned())
            } else {
                None
            }
        };

        // Initial baseline containing an already-succeeded task and active permission must be silent.
        let base = inventory(
            "b1",
            1,
            vec![
                summary(
                    s1.clone(),
                    Work::Task {
                        runtime_generation: nz(1),
                        task_generation: nz(1),
                        evidence: TaskEvidence::Succeeded,
                    },
                    true,
                    false,
                ),
                summary(s2.clone(), Work::Idle, false, false),
            ],
        );
        producer.observe_inventory(&base, &titles, &handle);
        assert!(handle.drain().is_empty());

        // s1 clears permission, s2 finishes a task and requests permission -> resolve s1, raise s2 completed + approval.
        let step1 = inventory(
            "b1",
            1,
            vec![
                summary(
                    s1.clone(),
                    Work::Task {
                        runtime_generation: nz(1),
                        task_generation: nz(1),
                        evidence: TaskEvidence::Succeeded,
                    },
                    false,
                    false,
                ),
                summary(
                    s2.clone(),
                    Work::Task {
                        runtime_generation: nz(1),
                        task_generation: nz(2),
                        evidence: TaskEvidence::Succeeded,
                    },
                    true,
                    true,
                ),
            ],
        );
        producer.observe_inventory(&step1, &titles, &handle);
        let cmds = handle.drain();
        assert_eq!(cmds.len(), 2);
        match &cmds[0] {
            SystemNotificationCommand::Raise(intent) => {
                assert_eq!(intent.level, NotificationLevel::Success);
                assert_eq!(intent.kind, NotificationKind::Event);
                assert_eq!(
                    intent.title,
                    SessionsMessage::SessionSystemNoticeCompletedTitle.ui_text()
                );
                assert_eq!(
                    intent.body,
                    SessionsMessage::SessionSystemNoticeCompletedWorkspaceBody
                        .ui_text()
                        .with_arg("workspace", UiValue::Text("Alpha".to_owned()))
                );
            }
            other => panic!("expected completed raise, got {other:?}"),
        }
        let s2_perm_key = match &cmds[1] {
            SystemNotificationCommand::Raise(intent) => {
                assert_eq!(intent.level, NotificationLevel::Warning);
                assert_eq!(intent.kind, NotificationKind::Task);
                assert_eq!(
                    intent.title,
                    SessionsMessage::SessionSystemNoticeApprovalTitle.ui_text()
                );
                intent.dedupe_key.clone()
            }
            other => panic!("expected approval raise, got {other:?}"),
        };

        // Same state produces zero duplicate notifications.
        producer.observe_inventory(&step1, &titles, &handle);
        assert!(handle.drain().is_empty());

        // s1 fails a new task with human title, s2 disappears -> raise s1 failed (with session title) and resolve s2 permission.
        let step2 = inventory(
            "b1",
            1,
            vec![summary(
                s1.clone(),
                Work::Task {
                    runtime_generation: nz(1),
                    task_generation: nz(3),
                    evidence: TaskEvidence::Failed,
                },
                false,
                true,
            )],
        );
        producer.observe_inventory(&step2, &titles, &handle);
        let cmds = handle.drain();
        assert_eq!(cmds.len(), 3);
        match &cmds[0] {
            SystemNotificationCommand::Raise(intent) => {
                assert_eq!(intent.level, NotificationLevel::Error);
                assert_eq!(intent.kind, NotificationKind::Event);
                assert_eq!(
                    intent.title,
                    SessionsMessage::SessionSystemNoticeFailedTitle.ui_text()
                );
                assert_eq!(
                    intent.body,
                    SessionsMessage::SessionSystemNoticeFailedBody
                        .ui_text()
                        .with_arg("session", UiValue::Text("Refactor auth".to_owned()))
                        .with_arg("workspace", UiValue::Text("Alpha".to_owned()))
                );
            }
            other => panic!("expected failed raise, got {other:?}"),
        }
        match &cmds[1] {
            SystemNotificationCommand::Raise(intent) => {
                assert_eq!(
                    intent.title,
                    SessionsMessage::SessionSystemNoticeInputTitle.ui_text()
                );
            }
            other => panic!("expected input raise, got {other:?}"),
        }
        assert_eq!(
            cmds[2],
            SystemNotificationCommand::Resolve {
                plugin_id: "sessions".to_owned(),
                dedupe_key: s2_perm_key,
            }
        );
    }

    #[test]
    fn observe_active_rows_emits_crash_only_on_live_transition() {
        let mut producer = SessionNotificationProducer::default();
        let handle = SystemNotificationHandle::new();
        let s1 = session("b1", "ws1", "sess-crash");
        let service = ServiceId {
            backend: BackendId::parse("b1").unwrap(),
            epoch: 9,
        };
        let scope = ScopeStamp {
            request: 1,
            service: Some(service),
            workspace: Some(s1.workspace.clone()),
        };
        let mut row = SessionRow::from_record(crate::reading::row::RowRecord {
            key: s1.clone(),
            title: "Crash test".to_owned(),
            state: RuntimeState::Running,
            revision: 1,
            generation: Some(1),
            incarnation: Some(4),
            transcript: Arc::default(),
            reading_namespace: 0,
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Arc::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            pending_local_queue: Vec::new(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            extension: None,
            permission_timeout: None,
            history_error: None,
        });
        let titles = |_: &SessionKey| Some("Crash test".to_owned());

        // Baseline running row is silent.
        let empty = HashSet::new();
        producer.observe_active_rows(
            &scope,
            true,
            &[row.clone()],
            &empty,
            &titles,
            Some("Alpha"),
            &handle,
        );
        assert!(handle.drain().is_empty());

        // Transition to Crashed emits one Error event.
        row.state = RuntimeState::Crashed {
            reason: "exit code 1".to_owned(),
        };
        producer.observe_active_rows(
            &scope,
            true,
            &[row.clone()],
            &empty,
            &titles,
            Some("Alpha"),
            &handle,
        );
        let cmds = handle.drain();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            SystemNotificationCommand::Raise(intent) => {
                assert_eq!(intent.level, NotificationLevel::Error);
                assert_eq!(intent.kind, NotificationKind::Event);
                assert_eq!(intent.dedupe_key, "crash:sess-crash:9:4");
                assert_eq!(
                    intent.title,
                    SessionsMessage::SessionSystemNoticeCrashedTitle.ui_text()
                );
            }
            other => panic!("expected crash raise, got {other:?}"),
        }

        // Repeating the same Crashed state does not re-emit.
        producer.observe_active_rows(
            &scope,
            true,
            &[row],
            &empty,
            &titles,
            Some("Alpha"),
            &handle,
        );
        assert!(handle.drain().is_empty());
    }

    #[test]
    fn skips_emission_and_clears_tracking_for_authoritative_backends() {
        let mut producer = SessionNotificationProducer::default();
        let handle = SystemNotificationHandle::new();
        let s1 = session("b1", "ws1", "sess-auth");
        let titles = |_: &SessionKey| Some("Auth".to_owned());

        let base = inventory("b1", 1, vec![summary(s1.clone(), Work::Idle, false, false)]);
        producer.observe_inventory(&base, &titles, &handle);
        let perm = inventory("b1", 1, vec![summary(s1.clone(), Work::Idle, true, false)]);
        producer.observe_inventory(&perm, &titles, &handle);
        assert_eq!(handle.drain().len(), 1);

        let mut auth = inventory("b1", 1, vec![summary(s1, Work::Idle, true, false)]);
        auth.authoritative_notification_backends =
            Arc::new([BackendId::parse("b1").unwrap()].into_iter().collect());
        producer.observe_inventory(&auth, &titles, &handle);
        let cmds = handle.drain();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], SystemNotificationCommand::Resolve { .. }));
    }

    #[test]
    fn completed_notifications_use_outcome_preview_in_body_when_present() {
        let mut producer = SessionNotificationProducer::default();
        let handle = SystemNotificationHandle::new();
        let s1 = session("b1", "ws1", "sess-1");
        let s2 = session("b1", "ws1", "sess-2");
        let titles = |key: &SessionKey| {
            if key == &s1 {
                Some("Refactor auth".to_owned())
            } else {
                None
            }
        };

        let base = inventory(
            "b1",
            1,
            vec![
                summary(s1.clone(), Work::Idle, false, false),
                summary(s2.clone(), Work::Idle, false, false),
            ],
        );
        producer.observe_inventory(&base, &titles, &handle);
        assert!(handle.drain().is_empty());

        let step = inventory(
            "b1",
            1,
            vec![
                summary_with_preview(
                    s1.clone(),
                    Work::Task {
                        runtime_generation: nz(1),
                        task_generation: nz(1),
                        evidence: TaskEvidence::Succeeded,
                    },
                    false,
                    false,
                    Some("All auth tests passed."),
                ),
                summary_with_preview(
                    s2.clone(),
                    Work::Task {
                        runtime_generation: nz(1),
                        task_generation: nz(1),
                        evidence: TaskEvidence::Succeeded,
                    },
                    false,
                    false,
                    Some("Finished migrating schema."),
                ),
            ],
        );
        producer.observe_inventory(&step, &titles, &handle);
        let cmds = handle.drain();
        assert_eq!(cmds.len(), 2);
        let find_intent = |target_session: &SessionKey| {
            let expected = NotificationTarget::Panel {
                workspace: target_session.workspace.clone(),
                resource: identity::resource(target_session),
            };
            cmds.iter()
                .find_map(|cmd| match cmd {
                    SystemNotificationCommand::Raise(intent) if intent.target == expected => {
                        Some(intent)
                    }
                    _ => None,
                })
                .expect("expected raise for target session")
        };
        let intent_s1 = find_intent(&s1);
        assert_eq!(
            intent_s1.title,
            SessionsMessage::SessionSystemNoticeCompletedSessionTitle
                .ui_text()
                .with_arg("session", UiValue::Text("Refactor auth".to_owned()))
        );
        assert_eq!(intent_s1.body, UiText::verbatim("All auth tests passed."));

        let intent_s2 = find_intent(&s2);
        assert_eq!(
            intent_s2.title,
            SessionsMessage::SessionSystemNoticeCompletedWorkspaceTitle
                .ui_text()
                .with_arg("workspace", UiValue::Text("Alpha".to_owned()))
        );
        assert_eq!(
            intent_s2.body,
            UiText::verbatim("Finished migrating schema.")
        );
    }
}
