//! Pure source-to-view merge helpers and incremental dirty-key tracking for sessions.
use std::{collections::HashMap, sync::Arc};

use octarium_api::{ServiceId, SessionKey, snapshots::SessionSnapshot};

use crate::{reading::row::SessionRow, window::tab::SessionTabSnapshot};

/// Lightweight source facts that can change a row or native tab without a
/// revision bump. The full snapshot is compared only through these fields; its
/// transcript is projected by the session history owner after the row exists.
pub(super) fn session_source_changed(previous: &SessionSnapshot, next: &SessionSnapshot) -> bool {
    previous.revision != next.revision
        || previous.opening != next.opening
        || previous.reading_window != next.reading_window
        || previous.runtime != next.runtime
        || previous.generation != next.generation
        || previous.summary.name_display != next.summary.name_display
        || previous.summary.name != next.summary.name
        || previous.summary.first_message != next.summary.first_message
        || previous.summary.unread_activity != next.summary.unread_activity
        || previous.summary.last_activity != next.summary.last_activity
        || previous.settings.agent != next.settings.agent
        || previous.conversation.work_completion != next.conversation.work_completion
        || previous.read_state != next.read_state
        || previous.permission_timeout != next.permission_timeout
        || previous.queue != next.queue
        || previous.queue_state != next.queue_state
        || previous.permissions != next.permissions
        || previous.conversation.pending_extension_request
            != next.conversation.pending_extension_request
        || previous.extension_request_version != next.extension_request_version
        || previous.commands != next.commands
        || previous.transition_prepared != next.transition_prepared
        || previous.input_capabilities != next.input_capabilities
        || previous.editor_text != next.editor_text
}

/// Rows/native tab facts rebuilt from one immutable session snapshot.
pub(crate) struct MergedSessions {
    pub(crate) sessions: Vec<SessionRow>,
    pub(crate) tabs: HashMap<SessionKey, SessionTabSnapshot>,
    pub(crate) snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    pub(crate) dirty: Vec<SessionKey>,
    #[cfg(test)]
    pub(super) rows_built: usize,
    #[cfg(test)]
    pub(super) tabs_built: usize,
}

/// Merge only source-new or source-changed sessions. Unchanged rows and native
/// tab facts move their existing handles; callers then retire leftovers.
#[cfg(test)]
pub(super) fn merge_sessions(
    previous_snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    previous_rows: &mut HashMap<SessionKey, SessionRow>,
    previous_tabs: &mut HashMap<SessionKey, SessionTabSnapshot>,
    sessions: &[Arc<SessionSnapshot>],
    service: &ServiceId,
    reset: bool,
) -> MergedSessions {
    merge_sessions_with(
        previous_snapshots,
        previous_rows,
        previous_tabs,
        sessions,
        service,
        reset,
        true,
    )
}

pub(crate) fn merge_sessions_with(
    previous_snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    previous_rows: &mut HashMap<SessionKey, SessionRow>,
    previous_tabs: &mut HashMap<SessionKey, SessionTabSnapshot>,
    sessions: &[Arc<SessionSnapshot>],
    _service: &ServiceId,
    reset: bool,
    preserve_transcripts: bool,
) -> MergedSessions {
    let mut next_snapshots = HashMap::with_capacity(sessions.len());
    let mut rows = Vec::with_capacity(sessions.len());
    let mut tabs = HashMap::with_capacity(sessions.len());
    let mut dirty = Vec::new();
    #[cfg(test)]
    let mut rows_built = 0;
    #[cfg(test)]
    let mut tabs_built = 0;
    for session in sessions {
        next_snapshots.insert(session.key.clone(), session.clone());
        if !reset
            && let Some(previous) = previous_snapshots.get(&session.key)
            && !session_source_changed(previous, session)
            && previous_rows.contains_key(&session.key)
            && previous_tabs.contains_key(&session.key)
        {
            // Streaming deltas and settings confirmations can advance without
            // a source revision bump. Reproject the retained row in either case.
            if !Arc::ptr_eq(previous, session)
                && (previous.transcript.stream != session.transcript.stream
                    || previous.settings != session.settings)
            {
                dirty.push(session.key.clone());
            }
            rows.push(previous_rows.remove(&session.key).unwrap());
            tabs.insert(
                session.key.clone(),
                previous_tabs.remove(&session.key).unwrap(),
            );
            continue;
        }
        // The history owner projects the live snapshot and saved prefix after
        // merge; the transport snapshot never supplies the rendered transcript.
        // A source-changed row keeps the last rendered transcript visible until
        // that owner replaces it, so a link or observation gap cannot blank it.
        let (transcript, reading_namespace) = if preserve_transcripts {
            previous_rows
                .get(&session.key)
                .map(|row| (row.transcript.clone(), row.reading_namespace))
                .unwrap_or_default()
        } else {
            (Arc::default(), 0)
        };
        rows.push(SessionRow::from_snapshot(
            session,
            transcript,
            reading_namespace,
        ));
        #[cfg(test)]
        {
            rows_built += 1;
        }
        tabs.insert(
            session.key.clone(),
            SessionTabSnapshot::from_snapshot(session),
        );
        #[cfg(test)]
        {
            tabs_built += 1;
        }
        dirty.push(session.key.clone());
    }
    MergedSessions {
        sessions: rows,
        tabs,
        snapshots: next_snapshots,
        dirty,
        #[cfg(test)]
        rows_built,
        #[cfg(test)]
        tabs_built,
    }
}

/// Keys that disappeared from the source since the last observation. They
/// stay in the dirty publication even though no row remains to carry them.
pub(crate) fn removed_session_keys(
    previous_rows: &HashMap<SessionKey, SessionRow>,
    previous_tabs: &HashMap<SessionKey, SessionTabSnapshot>,
    next_snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
) -> Vec<SessionKey> {
    previous_rows
        .keys()
        .filter(|key| !next_snapshots.contains_key(*key))
        .cloned()
        .chain(
            previous_tabs
                .keys()
                .filter(|key| {
                    !previous_rows.contains_key(*key) && !next_snapshots.contains_key(*key)
                })
                .cloned(),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, sync::Arc};

    use octarium_api::{
        BackendId, SessionKey, WorkspaceKey,
        snapshots::{OpeningSnapshot, SettingsSnapshot},
    };
    use octarium_domain::{
        ConversationSnapshot, ConversationState, RuntimeState, SessionId, SessionSummary,
        session::provenance::TranscriptSnapshot, workspace::WorkspaceId,
    };
    use octarium_ui_core::runtime::scope::ScopeStamp;
    use tokio::sync::Notify;

    use super::*;
    use crate::{
        composer::port::SessionPort,
        controller::{
            SessionHandle,
            mailbox::{Admission, Projection, channel},
        },
        runtime::{SessionsPublication, SessionsSlot},
    };

    fn key(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("count").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    fn snapshot(name: &str) -> Arc<SessionSnapshot> {
        let key = key(name);
        Arc::new(SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            summary: SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: Default::default(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            key,
            opening: None,
            generation: None,
            input_capabilities: None,
            permissions: Vec::new(),
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: TranscriptSnapshot::default(),
            conversation: ConversationSnapshot::from(&ConversationState::default()),
            settings: SettingsSnapshot::default(),
            runtime: RuntimeState::Idle,
            queue: Vec::new(),
            queue_state: None,
        })
    }

    fn fifty() -> Vec<Arc<SessionSnapshot>> {
        (0..50).map(|n| snapshot(&format!("session-{n}"))).collect()
    }

    fn service() -> ServiceId {
        ServiceId {
            backend: BackendId::parse("count").unwrap(),
            epoch: 1,
        }
    }

    #[test]
    fn one_changed_session_rebuilds_one_row_and_one_native_tab() {
        let sessions = fifty();
        let empty_snapshots = HashMap::new();
        let mut empty_rows = HashMap::new();
        let mut empty_tabs = HashMap::new();
        let first = merge_sessions(
            &empty_snapshots,
            &mut empty_rows,
            &mut empty_tabs,
            &sessions,
            &service(),
            false,
        );
        assert_eq!(first.rows_built, 50);
        assert_eq!(first.tabs_built, 50);
        let baseline_rows = first.sessions.clone();
        let baseline_tabs = first.tabs.clone();

        let mut changed = (*sessions[7]).clone();
        changed.revision += 1;
        changed.summary.unread_activity = true;
        let mut next_sessions = sessions.clone();
        next_sessions[7] = Arc::new(changed);
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut previous_tabs = first.tabs;
        let second = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &next_sessions,
            &service(),
            false,
        );
        assert_eq!(second.rows_built, 1);
        assert_eq!(second.tabs_built, 1);
        assert_eq!(second.dirty, vec![key("session-7")]);
        for (index, row) in second.sessions.iter().enumerate() {
            if index == 7 {
                assert!(!row.same_record(&baseline_rows[index]));
            } else {
                assert!(row.same_record(&baseline_rows[index]));
                assert_eq!(row.publication(), baseline_rows[index].publication());
                assert_eq!(
                    second.tabs.get(&row.key).unwrap(),
                    baseline_tabs.get(&row.key).unwrap()
                );
            }
        }
    }

    #[test]
    fn opening_incarnation_change_rebuilds_without_a_revision_bump() {
        let sessions = fifty();
        let mut first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let baseline_rows = first.sessions.clone();
        let mut changed = (*sessions[3]).clone();
        changed.opening = Some(OpeningSnapshot {
            incarnation: 2,
            history_loading: false,
            history_error: None,
            source_revision: 1,
        });
        let mut next_sessions = sessions.clone();
        next_sessions[3] = Arc::new(changed);
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let second = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut first.tabs,
            &next_sessions,
            &service(),
            false,
        );
        assert_eq!(second.rows_built, 1);
        assert_eq!(second.tabs_built, 1);
        assert_eq!(second.dirty, vec![key("session-3")]);
        for (index, row) in second.sessions.iter().enumerate() {
            if index == 3 {
                assert!(!row.same_record(&baseline_rows[index]));
            } else {
                assert!(row.same_record(&baseline_rows[index]));
            }
        }
    }

    #[test]
    fn activity_only_publication_refreshes_tab_facts_without_a_revision_change() {
        let mut previous = snapshot("activity-only");
        let mut next = (*previous).clone();
        next.summary.last_activity = 42;
        assert!(session_source_changed(&previous, &next));
        assert_eq!(
            SessionTabSnapshot::from_snapshot(&next).last_activity,
            Some(42)
        );
        Arc::make_mut(&mut previous).summary.last_activity = 42;
        assert!(!session_source_changed(&previous, &next));
    }

    #[test]
    fn model_switch_reprojects_the_picker_without_a_transcript_change() {
        use octarium_api::{
            commands::{ModelChoice, SettingsIntent},
            snapshots::{SettingAction, SettingChoice, SettingControl},
        };

        let control = |selected: &str| {
            let choices = ["A", "B"]
                .map(|id| {
                    let action =
                        SettingAction::Settings(SettingsIntent::Model(ModelChoice::new("p", id)));
                    let mut choice = SettingChoice::new(id, id, action);
                    choice.selected = id == selected;
                    choice
                })
                .into();
            SettingControl::new(selected, true, choices)
        };
        let mut source = snapshot("picker");
        Arc::make_mut(&mut source).settings.controls.model = Some(control("A"));
        let other = snapshot("other");
        let mut merged = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &[source.clone(), other.clone()],
            &service(),
            false,
        );
        let mut pending = control("A");
        pending.loading = true;
        for (model, dirty) in [(pending, true), (control("B"), true), (control("B"), false)] {
            Arc::make_mut(&mut source).settings.controls.model = Some(model);
            let mut rows = merged
                .sessions
                .into_iter()
                .map(|row| (row.key.clone(), row))
                .collect();
            merged = merge_sessions(
                &merged.snapshots,
                &mut rows,
                &mut merged.tabs,
                &[source.clone(), other.clone()],
                &service(),
                false,
            );
            let expected: Vec<_> = dirty.then(|| source.key.clone()).into_iter().collect();
            assert_eq!(merged.dirty, expected, "reproject only the changed picker");
            assert_eq!((merged.rows_built, merged.tabs_built), (0, 0));
        }
    }

    #[test]
    fn successive_live_revisions_reproject_without_rebuilding_the_tab() {
        let mut live = snapshot("live");
        Arc::make_mut(&mut live).conversation.phase = octarium_domain::ConversationPhase::Streaming;
        let other = snapshot("other");
        let service = service();
        let mut merged = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &[live.clone(), other.clone()],
            &service,
            false,
        );
        let (_, mut inbox) = channel();
        for (stream, expected) in [
            (1, vec![live.key.clone()]),
            (2, vec![live.key.clone()]),
            (2, vec![]),
        ] {
            Arc::make_mut(&mut live).transcript.stream = stream;
            let mut retained = merged
                .sessions
                .into_iter()
                .map(|row| (row.key.clone(), row))
                .collect();
            merged = merge_sessions(
                &merged.snapshots,
                &mut retained,
                &mut merged.tabs,
                &[live.clone(), other.clone()],
                &service,
                false,
            );
            assert_eq!((merged.rows_built, merged.tabs_built), (0, 0));
            let dirty = merged.dirty.iter().cloned().collect();
            let rebuilt = inbox.project(
                &SessionHandle::default(),
                &mut merged.sessions,
                Projection {
                    request: 1,
                    service: Some(&service),
                    owner: None,
                    snapshots: &merged.snapshots,
                    project: &|_| None,
                    dirty: &dirty,
                    all: false,
                },
            );
            assert_eq!(rebuilt, expected);
        }
    }

    #[test]
    fn read_state_only_publication_dirties_the_session_without_a_revision_change() {
        let previous = snapshot("read-state-only");
        let mut next = (*previous).clone();
        next.read_state.unread = octarium_api::UnreadCount::Count(3);
        assert_eq!(previous.revision, next.revision);
        assert!(session_source_changed(&previous, &next));
        assert!(!session_source_changed(&next, &next));
    }

    #[test]
    fn control_and_interaction_fields_dirty_the_session_without_a_revision_change() {
        let base = snapshot("control-fields");
        let mut changed = (*base).clone();
        changed.transition_prepared = true;
        assert!(session_source_changed(&base, &changed));

        let mut changed = (*base).clone();
        changed.input_capabilities = Some(octarium_api::snapshots::InputCapabilities::new(
            true, false, false,
        ));
        assert!(session_source_changed(&base, &changed));

        let mut changed = (*base).clone();
        changed.commands = Some(octarium_api::snapshots::SessionCommandInventory::new(
            1,
            Vec::new(),
        ));
        assert!(session_source_changed(&base, &changed));

        let mut changed = (*base).clone();
        changed.extension_request_version =
            Some(octarium_api::identity::ExtensionRequestVersion::new(
                std::num::NonZeroU64::new(1).unwrap(),
            ));
        assert!(session_source_changed(&base, &changed));
    }

    #[test]
    fn one_source_change_plus_one_local_ack_reaches_latest_without_rebuilding_other_rows() {
        let sessions = fifty();
        let first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let baseline_rows = first.sessions.clone();
        let mut rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut tabs = first.tabs;
        let mut changed = (*sessions[7]).clone();
        changed.revision += 1;
        changed.conversation.phase = octarium_domain::ConversationPhase::Streaming;
        let mut next_sessions = sessions.clone();
        next_sessions[7] = Arc::new(changed);
        let merged = merge_sessions(
            &first.snapshots,
            &mut rows,
            &mut tabs,
            &next_sessions,
            &service(),
            false,
        );
        assert_eq!(merged.rows_built, 1);
        assert_eq!(merged.tabs_built, 1);
        let mut rows = merged.sessions;
        let service = service();
        let source_dirty: HashSet<_> = merged.dirty.iter().cloned().collect();
        let (mailbox, mut inbox) = channel();
        let rebuild = inbox.project(
            &SessionHandle::default(),
            &mut rows,
            Projection {
                request: 1,
                service: Some(&service),
                owner: None,
                snapshots: &merged.snapshots,
                project: &|_| None,
                dirty: &source_dirty,
                all: false,
            },
        );
        assert_eq!(rebuild, vec![key("session-7")]);
        for (index, row) in rows.iter().enumerate() {
            if index == 7 {
                assert!(!row.same_record(&baseline_rows[index]));
            } else {
                assert!(row.same_record(&baseline_rows[index]));
                assert_eq!(row.publication(), baseline_rows[index].publication());
            }
        }

        let local = key("session-9");
        mailbox
            .acknowledge_binding(1, local.clone(), 1, 1)
            .expect("local binding acknowledgment is queued");
        let mut handle = SessionHandle::default();
        let outcome = inbox.dispatch(
            &mut handle,
            Admission {
                request: 1,
                published: 1,
                backend: None,
                owner: None,
                snapshots: &merged.snapshots,
                project: &|_| None,
            },
        );
        assert!(outcome.changed);
        let local_rebuild = inbox.project(
            &handle,
            &mut rows,
            Projection {
                request: 1,
                service: Some(&service),
                owner: None,
                snapshots: &merged.snapshots,
                project: &|_| None,
                dirty: &HashSet::new(),
                all: false,
            },
        );
        assert_eq!(local_rebuild, vec![local.clone()]);

        let expected = rows.len();
        let pub_data = SessionsPublication {
            sessions: rows,
            ..Default::default()
        };
        let slot = SessionsSlot::new(Arc::new(Notify::new()));
        slot.publish(
            ScopeStamp {
                request: 1,
                service: Some(service),
                workspace: Some(key("session-0").workspace),
            },
            pub_data,
        );
        // The publication is a snapshot, not a delta: the window folds change
        // per key from the rows and tab facts it holds.
        let taken = slot.take_for_snapshot();
        assert_eq!(taken.value.sessions.len(), expected);
        assert!(
            taken
                .value
                .sessions
                .iter()
                .any(|row| row.key == key("session-7"))
        );
        assert!(taken.value.sessions.iter().any(|row| row.key == local));
    }

    #[test]
    fn reconnect_merge_keeps_last_transcript_until_the_new_reading_arrives() {
        let sessions = vec![snapshot("session-0")];
        let first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let transcript = Arc::new(Vec::new());
        let retained = SessionRow::from_snapshot(&sessions[0], transcript.clone(), 7);
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        previous_rows.insert(key("session-0"), retained);
        let mut previous_tabs = first.tabs;
        let mut changed = (*sessions[0]).clone();
        changed.revision += 1;
        let merged = merge_sessions_with(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &[Arc::new(changed)],
            &service(),
            true,
            true,
        );
        assert_eq!(merged.sessions.len(), 1);
        assert!(Arc::ptr_eq(&merged.sessions[0].transcript, &transcript));
        assert_eq!(merged.sessions[0].reading_namespace, 7);
    }

    #[test]
    fn removed_session_is_dropped_and_reported_dirty() {
        let sessions = vec![snapshot("session-0"), snapshot("session-1")];
        let first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut previous_tabs = first.tabs;
        let next = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &sessions[..1],
            &service(),
            false,
        );
        assert_eq!(next.sessions.len(), 1);
        assert_eq!(next.tabs.len(), 1);
        let removed = removed_session_keys(&previous_rows, &previous_tabs, &next.snapshots);
        assert_eq!(removed, vec![key("session-1")]);
    }

    #[test]
    fn scope_reset_rebuilds_every_row() {
        let sessions = fifty();
        let empty_snapshots = HashMap::new();
        let mut empty_rows = HashMap::new();
        let mut empty_tabs = HashMap::new();
        let first = merge_sessions(
            &empty_snapshots,
            &mut empty_rows,
            &mut empty_tabs,
            &sessions,
            &service(),
            false,
        );
        let baseline_rows = first.sessions.clone();
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut previous_tabs = first.tabs;
        let reset = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &sessions,
            &service(),
            true,
        );
        assert_eq!(reset.rows_built, 50);
        assert_eq!(reset.tabs_built, 50);
        assert_eq!(reset.dirty.len(), 50);
        for (index, row) in reset.sessions.iter().enumerate() {
            assert!(!row.same_record(&baseline_rows[index]));
        }
    }
}
