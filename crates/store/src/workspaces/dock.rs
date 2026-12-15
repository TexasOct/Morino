//! Persisted v3 dock snapshots and workspace restore validation.
//! Re-exported from `octarium-client-store`.

pub use octarium_client_store::dock::WorkspaceSnapshot;

#[cfg(test)]
mod tests {
    use std::{
        collections::{HashMap, HashSet},
        path::{Path, PathBuf},
    };

    use octarium_domain::{
        SessionId,
        session::model::ThinkingLevel,
        workspace::{
            DecodedPanelPayload, IdentityError, MAX_OPEN_TABS, ProjectId, RestorePathError,
            RestoredPathStatus, UnavailableResourceReason, WorkspaceFileId, WorkspaceId,
            WorkspacePanelPayload, WorkspaceRestoreResolver, WorkspaceTabKey, decode_panel_payload,
            encode_panel_payload,
        },
    };
    use serde_json::{Value, json};
    use tempfile::{TempDir, tempdir};

    use crate::workspaces::registry::{OpenTabRegistry, OpenTabResult, ProjectIdExt as _};
    use octarium_client_store::dock::{
        DOCK_STATE_VERSION, NavigatorMode, PanelSnapshot, PanelSnapshotInfo, RestoredTabDescriptor,
        SessionHistoryState, SessionModelState, SessionWorkspaceState, TAB_PANEL_NAME,
        UnavailableResourceDescriptor, WorkspaceRestoreError, WorkspaceSnapshot,
        WorkspaceSnapshotAdapter, empty_dock_state, encode_panel_snapshot, prune_subagent_panels,
    };

    /// Scripted results exercise restore behavior without duplicating path security.
    #[derive(Clone, Debug)]
    struct FakeResolver {
        id: WorkspaceId,
        root: PathBuf,
        statuses: HashMap<PathBuf, RestoredPathStatus>,
        canonical: HashMap<PathBuf, PathBuf>,
        denied: HashSet<PathBuf>,
    }

    impl FakeResolver {
        fn new(root: &Path) -> Self {
            Self {
                id: WorkspaceId::new(),
                root: root.canonicalize().unwrap(),
                statuses: HashMap::new(),
                canonical: HashMap::new(),
                denied: HashSet::new(),
            }
        }

        fn with_status(mut self, path: &str, status: RestoredPathStatus) -> Self {
            self.statuses.insert(PathBuf::from(path), status);
            self
        }

        fn with_alias(mut self, path: &str, canonical: &str) -> Self {
            self.canonical
                .insert(PathBuf::from(path), PathBuf::from(canonical));
            self
        }

        fn with_denied(mut self, path: &str) -> Self {
            self.denied.insert(PathBuf::from(path));
            self
        }
    }

    impl WorkspaceRestoreResolver for FakeResolver {
        fn workspace_root(&self) -> &Path {
            &self.root
        }

        fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError> {
            Ok(self.id.clone())
        }

        fn canonical_file_identity(
            &self,
            path: &WorkspaceFileId,
        ) -> Result<WorkspaceFileId, RestorePathError> {
            if self.denied.contains(path.as_path()) {
                return Err(RestorePathError::Denied);
            }
            if self.statuses.get(path.as_path()) == Some(&RestoredPathStatus::Directory) {
                return Err(RestorePathError::Unreadable(
                    "workspace file path points to a directory".into(),
                ));
            }
            match self.canonical.get(path.as_path()) {
                Some(target) => WorkspaceFileId::new(target).map_err(|_| RestorePathError::Denied),
                None => Ok(path.clone()),
            }
        }

        fn restored_path_status(
            &self,
            path: &WorkspaceFileId,
        ) -> Result<RestoredPathStatus, RestorePathError> {
            if self.denied.contains(path.as_path()) {
                return Err(RestorePathError::Denied);
            }
            Ok(self
                .statuses
                .get(path.as_path())
                .copied()
                .unwrap_or(RestoredPathStatus::Missing))
        }
    }

    #[test]
    fn terminal_panels_do_not_consume_the_non_terminal_tab_budget() {
        use octarium_domain::workspace::{
            TerminalAgentKind, TerminalAgentRestore, WorkspaceTerminalId,
        };
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let panels = (0..MAX_OPEN_TABS + 1)
            .map(|i| {
                encode_panel_snapshot(&if i % 2 == 0 {
                    WorkspacePanelPayload::Terminal(WorkspaceTerminalId::new())
                } else {
                    WorkspacePanelPayload::ManagedTerminal {
                        id: WorkspaceTerminalId::new(),
                        restore: TerminalAgentRestore::new(TerminalAgentKind::Pi),
                    }
                })
            })
            .collect();
        WorkspaceSnapshotAdapter::validate_for_restore(
            &snapshot(&resolver, panels),
            &resolver,
            |_| true,
        )
        .unwrap();
        let panels = (0..MAX_OPEN_TABS + 1)
            .map(|i| {
                encode_panel_snapshot(&WorkspacePanelPayload::File(
                    WorkspaceFileId::new(format!("{i}.rs")).unwrap(),
                ))
            })
            .collect();
        assert!(
            WorkspaceSnapshotAdapter::validate_for_restore(
                &snapshot(&resolver, panels),
                &resolver,
                |_| true
            )
            .is_err()
        );
    }

    fn resolver(directory: &TempDir) -> FakeResolver {
        FakeResolver::new(directory.path())
    }

    fn tabs(children: Vec<PanelSnapshot>, active_index: usize) -> PanelSnapshot {
        PanelSnapshot {
            panel_name: TAB_PANEL_NAME.into(),
            children,
            info: PanelSnapshotInfo::Tabs { active_index },
        }
    }

    fn snapshot(resolver: &FakeResolver, children: Vec<PanelSnapshot>) -> WorkspaceSnapshot {
        let mut state = WorkspaceSnapshot::empty(resolver).unwrap();
        state.dock.center.children = vec![tabs(children, 0)];
        state.dock.center.info = PanelSnapshotInfo::Stack {
            sizes: vec![400.0],
            axis: 0,
        };
        state
    }

    #[test]
    fn identities_are_stable_and_paths_are_normalized() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        assert_eq!(
            WorkspaceSnapshot::empty(&resolver).unwrap().workspace_id,
            resolver.workspace_identity().unwrap()
        );
        assert_eq!(
            WorkspaceFileId::new("src/./main.rs").unwrap(),
            WorkspaceFileId::new("src/main.rs").unwrap()
        );
        assert!(WorkspaceId::new() != WorkspaceId::new());
        assert!(WorkspaceFileId::new("../outside").is_err());
        assert!(WorkspaceFileId::new("/absolute").is_err());
    }

    #[test]
    fn project_identity_survives_a_missing_root() {
        let directory = tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let missing = root.join("gone");

        assert_eq!(
            ProjectId::from_canonical_root(&root).unwrap().as_path(),
            root
        );
        assert_eq!(
            ProjectId::from_canonical_root(&missing),
            Err(IdentityError::WorkspaceRootNotCanonical)
        );
        std::fs::write(root.join("regular.txt"), "content").unwrap();
        assert_eq!(
            ProjectId::from_canonical_root(&root.join("regular.txt")),
            Err(IdentityError::WorkspaceRootNotCanonical)
        );

        // A persisted identity is structural, so a missing root still loads.
        let persisted = ProjectId::from_persisted_path(&missing).unwrap();
        assert_eq!(persisted.as_path(), missing.as_path());
        let encoded = serde_json::to_string(missing.to_str().unwrap()).unwrap();
        assert_eq!(
            serde_json::from_str::<ProjectId>(&encoded).unwrap(),
            persisted
        );

        assert!(ProjectId::from_persisted_path(Path::new("relative/root")).is_err());
        assert!(ProjectId::from_persisted_path(&root.join("..")).is_err());
        assert!(serde_json::from_str::<ProjectId>("\"relative/root\"").is_err());
        assert!(serde_json::from_str::<ProjectId>("\"/nested/../root\"").is_err());
    }

    #[test]
    fn workset_id_round_trips_and_snapshot_checks_id_and_root_independently() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let mut snapshot = WorkspaceSnapshot::empty(&resolver).unwrap();
        let encoded = serde_json::to_string(&snapshot.workspace_id).unwrap();
        assert_eq!(
            serde_json::from_str::<WorkspaceId>(&encoded).unwrap(),
            snapshot.workspace_id
        );
        assert!(WorkspaceId::parse(" ").is_err());
        assert!(WorkspaceId::parse("x".repeat(129)).is_err());
        assert!(
            WorkspaceSnapshotAdapter::validate_for_restore(&snapshot, &resolver, |_| true).is_ok()
        );
        snapshot.workspace_id = WorkspaceId::new();
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_for_restore(&snapshot, &resolver, |_| true),
            Err(WorkspaceRestoreError::WorkspaceIdentityMismatch)
        );
        snapshot.workspace_id = resolver.id.clone();
        snapshot.workspace_root = directory.path().join("elsewhere");
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_for_restore(&snapshot, &resolver, |_| true),
            Err(WorkspaceRestoreError::WorkspaceRootMismatch)
        );
    }

    #[test]
    fn registry_opens_once_and_focuses_existing_handle() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let key = WorkspaceTabKey::session(SessionId::new("session-1"));
        let mut registry = OpenTabRegistry::new(&resolver);
        assert!(matches!(
            registry.open_or_focus(key.clone(), |_| 41),
            Ok(OpenTabResult::Opened(41))
        ));
        assert!(matches!(
            registry.open_or_focus(key.clone(), |_| 99),
            Ok(OpenTabResult::FocusExisting(41))
        ));
        assert_eq!(registry.lookup(&key).unwrap(), Some(&41));
        assert_eq!(registry.unregister(&key).unwrap(), Some(41));
    }

    #[test]
    fn scripted_aliases_share_one_registry_and_restore_identity() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory).with_alias("alias/file.rs", "actual/file.rs");
        let mut registry = OpenTabRegistry::new(&resolver);
        let actual = WorkspaceTabKey::file(WorkspaceFileId::new("actual/file.rs").unwrap());

        assert!(matches!(
            registry.open_or_focus(
                WorkspaceTabKey::file(WorkspaceFileId::new("alias/file.rs").unwrap()),
                |_| 41
            ),
            Ok(OpenTabResult::Opened(41))
        ));
        assert!(matches!(
            registry.open_or_focus(actual.clone(), |_| 99),
            Ok(OpenTabResult::FocusExisting(41))
        ));
        assert_eq!(registry.lookup(&actual).unwrap(), Some(&41));
        assert_eq!(registry.len(), 1);

        // The same alias identity drives restore validation.
        let state = snapshot(
            &resolver,
            vec![
                encode_panel_snapshot(&WorkspacePanelPayload::File(
                    WorkspaceFileId::new("alias/file.rs").unwrap(),
                )),
                encode_panel_snapshot(&WorkspacePanelPayload::File(
                    WorkspaceFileId::new("actual/file.rs").unwrap(),
                )),
            ],
        );
        assert!(matches!(
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true),
            Err(WorkspaceRestoreError::DuplicateLogicalTab(_))
        ));
    }

    #[test]
    fn scripted_denial_is_reported_as_an_escaping_path() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory).with_denied("escape/missing.rs");
        let path = WorkspaceFileId::new("escape/missing.rs").unwrap();
        let mut state = snapshot(
            &resolver,
            vec![encode_panel_snapshot(&WorkspacePanelPayload::File(
                path.clone(),
            ))],
        );
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true),
            Err(WorkspaceRestoreError::PathEscapesWorkspace(path.clone()))
        );
        state.dock = empty_dock_state();
        state.expanded_paths.push(path.clone());
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true),
            Err(WorkspaceRestoreError::InvalidExpandedPath(path))
        );
    }

    #[test]
    fn panel_payloads_round_trip_and_unknown_kinds_remain_describable() {
        let payload =
            WorkspacePanelPayload::File(WorkspaceFileId::new("src/workspace_state.rs").unwrap());
        assert_eq!(
            decode_panel_payload(&encode_panel_payload(&payload)).unwrap(),
            DecodedPanelPayload::Known(payload)
        );
        assert!(matches!(
            decode_panel_payload(&json!({"kind": "future", "id": "1"})).unwrap(),
            DecodedPanelPayload::Unknown { kind, .. } if kind == "future"
        ));
        assert!(decode_panel_payload(&json!({"kind": "file", "path": "../bad"})).is_err());
        // Unknown kinds own their fields: they are retained, not rejected.
        assert!(matches!(
            decode_panel_payload(&json!({"kind": "future", "unsaved": "secret"})).unwrap(),
            DecodedPanelPayload::Unknown { kind, .. } if kind == "future"
        ));
    }

    #[test]
    fn dock_state_round_trips_and_reports_missing_resources() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory)
            .with_status("src", RestoredPathStatus::Directory)
            .with_status("src/main.rs", RestoredPathStatus::File);
        let mut state = snapshot(
            &resolver,
            vec![
                encode_panel_snapshot(&WorkspacePanelPayload::Session(SessionId::new("missing"))),
                encode_panel_snapshot(&WorkspacePanelPayload::File(
                    WorkspaceFileId::new("src/main.rs").unwrap(),
                )),
                encode_panel_snapshot(&WorkspacePanelPayload::File(
                    WorkspaceFileId::new("src/missing.rs").unwrap(),
                )),
            ],
        );
        state.dock.center.children[0].info = PanelSnapshotInfo::Tabs { active_index: 2 };
        state.navigator_mode = NavigatorMode::Files;
        state.navigator_width = 360.0;
        state
            .expanded_paths
            .push(WorkspaceFileId::new("src").unwrap());
        let encoded = serde_json::to_vec(&state).unwrap();
        let decoded: WorkspaceSnapshot = serde_json::from_slice(&encoded).unwrap();
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&decoded, &resolver, |_| false).unwrap();
        assert_eq!(validated.tabs().len(), 3);
        assert!(matches!(
            validated.tabs()[0],
            RestoredTabDescriptor::Unavailable(_)
        ));
        assert!(matches!(
            validated.tabs()[1],
            RestoredTabDescriptor::Available(_)
        ));
        assert!(matches!(
            validated.tabs()[2],
            RestoredTabDescriptor::Unavailable(_)
        ));
        let PanelSnapshotInfo::Tabs { active_index } =
            &validated.snapshot().dock.center.children[0].info
        else {
            panic!("expected restored tab group");
        };
        assert_eq!(*active_index, 2);
        assert_eq!(validated.snapshot().navigator_mode, NavigatorMode::Files);
        assert_eq!(validated.snapshot().navigator_width, 360.0);
        assert_eq!(validated.snapshot().expanded_paths.len(), 1);
        let keys: Vec<_> = validated
            .tabs()
            .iter()
            .map(|tab| match tab {
                RestoredTabDescriptor::Available(key) => Some(key.clone()),
                RestoredTabDescriptor::Unavailable(descriptor) => descriptor.tab_key.clone(),
            })
            .collect();
        assert!(matches!(keys[0], Some(WorkspaceTabKey::Session { .. })));
        assert!(matches!(keys[1], Some(WorkspaceTabKey::File { .. })));
    }

    #[test]
    fn unknown_future_panel_becomes_an_unavailable_descriptor() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let future = PanelSnapshot {
            panel_name: "FuturePanel".into(),
            children: Vec::new(),
            info: PanelSnapshotInfo::Panel(json!({"kind": "future_resource", "id": "42"})),
        };
        let state = snapshot(&resolver, vec![future.clone()]);
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true).unwrap();
        assert_eq!(
            validated.tabs(),
            &[RestoredTabDescriptor::Unavailable(
                UnavailableResourceDescriptor {
                    tab_key: None,
                    original_panel: future,
                    reason: UnavailableResourceReason::UnknownPanel {
                        panel_name: "FuturePanel".into(),
                        kind: "future_resource".into(),
                    },
                }
            )]
        );
    }

    #[test]
    fn duplicate_logical_tabs_are_rejected_before_dock_load() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let panel = encode_panel_snapshot(&WorkspacePanelPayload::Session(SessionId::new("same")));
        let state = snapshot(&resolver, vec![panel.clone(), panel]);
        assert!(matches!(
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true),
            Err(WorkspaceRestoreError::DuplicateLogicalTab(_))
        ));
    }

    #[test]
    fn invalid_layout_and_escaping_paths_are_rejected() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let mut state = snapshot(&resolver, Vec::new());
        state.dock.center.children[0] = tabs(Vec::new(), 1);
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true),
            Err(WorkspaceRestoreError::InvalidTabs)
        );

        let raw = serde_json::to_value(WorkspaceSnapshot::empty(&resolver).unwrap()).unwrap();
        let mut raw = raw.as_object().unwrap().clone();
        raw.insert("expandedPaths".into(), json!(["../outside"]));
        assert!(serde_json::from_value::<WorkspaceSnapshot>(Value::Object(raw)).is_err());
    }

    #[test]
    fn invalid_dock_version_and_invalid_split_sizes_are_rejected() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let mut state = WorkspaceSnapshot::empty(&resolver).unwrap();
        state.dock.version = None;
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_structure(&state),
            Err(WorkspaceRestoreError::UnsupportedDockVersion(None))
        );

        state.dock.version = Some(DOCK_STATE_VERSION);
        state.dock.center.info = PanelSnapshotInfo::Stack {
            sizes: vec![200.0],
            axis: 0,
        };
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_structure(&state),
            Err(WorkspaceRestoreError::InvalidStack)
        );
    }

    #[test]
    fn session_workspace_state_round_trips_and_requires_an_open_tab() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let session = SessionId::new("restored");
        let mut state = snapshot(
            &resolver,
            vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
                session.clone(),
            ))],
        );
        let saved = SessionWorkspaceState {
            history: SessionHistoryState::Unknown,
            name: Some("Saved name".into()),
            prompt_draft: "half a prompt".into(),
            model: Some(SessionModelState {
                provider: "p".into(),
                id: "m".into(),
                name: "Model".into(),
                reasoning: true,
            }),
            thinking_level: Some(ThinkingLevel::High),
        };
        state.sessions.insert(session.clone(), saved.clone());
        let encoded = serde_json::to_value(&state).unwrap();
        assert_eq!(
            encoded["sessions"]["restored"]["promptDraft"],
            "half a prompt"
        );
        assert_eq!(encoded["sessions"]["restored"]["thinkingLevel"], "high");
        assert_eq!(encoded["sessions"]["restored"]["model"]["modelId"], "m");
        let decoded: WorkspaceSnapshot = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.sessions.get(&session), Some(&saved));
        assert!(
            WorkspaceSnapshotAdapter::validate_for_restore(&decoded, &resolver, |_| true).is_ok()
        );

        // The nested record rejects an unknown extra field.
        let mut raw = serde_json::to_value(&state).unwrap();
        raw["sessions"]["restored"]["extra"] = json!(true);
        assert!(serde_json::from_value::<WorkspaceSnapshot>(raw).is_err());

        // A record whose session leaf is not open in the dock is rejected.
        let mut orphan = state.clone();
        orphan.sessions.clear();
        orphan
            .sessions
            .insert(SessionId::new("closed"), saved.clone());
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_structure(&orphan),
            Err(WorkspaceRestoreError::SessionStateWithoutTab(
                SessionId::new("closed")
            ))
        );

        // A malformed bounded field is rejected.
        let mut invalid = state;
        invalid.sessions.insert(
            session.clone(),
            SessionWorkspaceState {
                name: Some("bad\nname".into()),
                ..saved
            },
        );
        assert_eq!(
            WorkspaceSnapshotAdapter::validate_structure(&invalid),
            Err(WorkspaceRestoreError::InvalidSessionState(session))
        );
    }

    #[test]
    fn empty_root_is_a_valid_dock_snapshot() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let state = WorkspaceSnapshot::empty(&resolver).unwrap();
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |_| true).unwrap();
        assert!(validated.tabs().is_empty());
    }

    #[test]
    fn session_history_provenance_reads_legacy_and_validates_saved_paths() {
        let legacy: SessionWorkspaceState =
            serde_json::from_value(json!({"promptDraft":"legacy"})).unwrap();
        assert_eq!(legacy.history, SessionHistoryState::Unknown);
        assert!(
            serde_json::to_value(&legacy)
                .unwrap()
                .get("history")
                .is_none()
        );
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let id = SessionId::new("known");
        for history in [
            SessionHistoryState::Pathless,
            SessionHistoryState::Saved(directory.path().join("missing.jsonl")),
        ] {
            let saved = SessionWorkspaceState {
                history,
                ..Default::default()
            };
            assert_eq!(
                serde_json::from_value::<SessionWorkspaceState>(
                    serde_json::to_value(&saved).unwrap()
                )
                .unwrap(),
                saved
            );
            let mut state = snapshot(
                &resolver,
                vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
                    id.clone(),
                ))],
            );
            state.sessions.insert(id.clone(), saved);
            assert!(WorkspaceSnapshotAdapter::validate_structure(&state).is_ok());
        }
        for path in [
            PathBuf::from("relative.jsonl"),
            PathBuf::from(""),
            PathBuf::from("/bad\npath"),
        ] {
            let mut state = snapshot(
                &resolver,
                vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
                    id.clone(),
                ))],
            );
            state.sessions.insert(
                id.clone(),
                SessionWorkspaceState {
                    history: SessionHistoryState::Saved(path),
                    ..Default::default()
                },
            );
            assert_eq!(
                WorkspaceSnapshotAdapter::validate_structure(&state),
                Err(WorkspaceRestoreError::InvalidSessionState(id.clone()))
            );
        }
    }

    #[test]
    fn missing_subagent_owner_prunes_its_group_and_preserves_legacy_active_tab() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let missing = SessionId::new("missing-agent-owner");
        let session =
            encode_panel_snapshot(&WorkspacePanelPayload::Session(SessionId::new("keep")));
        let terminal = encode_panel_snapshot(&WorkspacePanelPayload::Terminal(
            octarium_domain::workspace::WorkspaceTerminalId::parse("keep-terminal").unwrap(),
        ));
        let auxiliary = encode_panel_snapshot(&WorkspacePanelPayload::Subagents(missing.clone()));
        let mut state = snapshot(&resolver, vec![session.clone(), terminal.clone()]);
        state.dock.center.children[0].info = PanelSnapshotInfo::Tabs { active_index: 1 };
        state.dock.center.children.push(tabs(vec![auxiliary], 0));
        state.dock.center.info = PanelSnapshotInfo::Stack {
            sizes: vec![640., 320.],
            axis: 0,
        };
        state
            .sessions
            .insert(missing.clone(), SessionWorkspaceState::default());
        let before = state.clone();
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&state, &resolver, |id| id != &missing)
                .unwrap();
        assert_eq!(state, before);
        assert_eq!(validated.snapshot().dock.center.children.len(), 1);
        assert_eq!(
            validated.snapshot().dock.center.children[0].children,
            vec![session, terminal]
        );
        assert_eq!(
            validated.snapshot().dock.center.children[0].info,
            PanelSnapshotInfo::Tabs { active_index: 1 }
        );
        assert_eq!(
            validated.snapshot().dock.center.info,
            PanelSnapshotInfo::Stack {
                sizes: vec![640.],
                axis: 0
            }
        );
        assert!(!validated.snapshot().sessions.contains_key(&missing));
        assert_eq!(validated.tabs().len(), 2);
    }

    #[test]
    fn subagent_only_dock_retains_headless_owner_state_and_round_trips_identity() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let owner = SessionId::new("headless-owner");
        let mut state = snapshot(
            &resolver,
            vec![encode_panel_snapshot(&WorkspacePanelPayload::Subagents(
                owner.clone(),
            ))],
        );
        state.sessions.insert(
            owner.clone(),
            SessionWorkspaceState {
                prompt_draft: "retained draft".into(),
                ..Default::default()
            },
        );
        let wire = serde_json::to_value(&state).unwrap();
        assert_eq!(
            wire["dock"]["center"]["children"][0]["children"][0]["info"]["panel"],
            json!({"kind":"subagents", "sessionId":"headless-owner"})
        );
        let decoded: WorkspaceSnapshot = serde_json::from_value(wire).unwrap();
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&decoded, &resolver, |_| true).unwrap();
        assert_eq!(validated.snapshot(), &state);
        assert_eq!(
            validated.tabs(),
            &[RestoredTabDescriptor::Available(
                WorkspaceTabKey::subagents(owner)
            )]
        );
    }
    #[test]
    fn workspace_browser_restores_without_any_session_and_is_never_pruned() {
        let directory = tempdir().unwrap();
        let resolver = resolver(&directory);
        let panel = encode_panel_snapshot(&WorkspacePanelPayload::SubagentsBrowser);
        let state = snapshot(&resolver, vec![panel.clone()]);
        let wire = serde_json::to_value(&state).unwrap();
        assert_eq!(
            wire["dock"]["center"]["children"][0]["children"][0]["info"]["panel"],
            json!({"kind":"subagents_browser"})
        );
        let decoded: WorkspaceSnapshot = serde_json::from_value(wire).unwrap();
        let validated =
            WorkspaceSnapshotAdapter::validate_for_restore(&decoded, &resolver, |_| false).unwrap();
        assert_eq!(
            validated.tabs(),
            &[RestoredTabDescriptor::Available(
                WorkspaceTabKey::SubagentsBrowser
            )]
        );
        assert_eq!(validated.snapshot(), &state);
        assert!(validated.snapshot().sessions.is_empty());
        let mut pruned = state.dock.clone();
        prune_subagent_panels(&mut pruned, |_| false);
        assert_eq!(pruned, state.dock);
        let duplicate = snapshot(&resolver, vec![panel.clone(), panel]);
        assert!(matches!(
            WorkspaceSnapshotAdapter::validate_structure(&duplicate),
            Err(WorkspaceRestoreError::DuplicateLogicalTab(
                WorkspaceTabKey::SubagentsBrowser
            ))
        ));
    }
}
