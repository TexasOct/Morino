use morino_agent_protocol::{
    AgentCatalog, AgentCatalogError, AvailableModel, CapturedHistory, ModelCapabilities,
    ModelCatalog, ModelDefaults, ModelIdentity, NativeSessionRef, RecordedSelection, SavedHistory,
    SavedOpening, SavedSession, ThinkingLevel,
};
use morino_api::commands::{CommandResult, ModelChoice, SettingsIntent, ThinkingChoice};
use morino_domain::session::history::HistoryBatch;

use super::*;

#[derive(Default)]
struct MemoryCatalog {
    calls: Mutex<Vec<String>>,
    foreign: bool,
    initial_catalog: Option<ModelCatalog>,
    cached_catalog: Mutex<Option<ModelCatalog>>,
}
impl AgentCatalog for MemoryCatalog {
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        Ok(workspace.join("catalog-authority"))
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        storage: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("discover:{}", storage.display()));
        Ok(vec![SavedSession {
            summary: morino_domain::SessionSummary {
                id: SessionId::new("opaque-saved"),
                session_file: None,
                workspace_root: workspace.to_path_buf(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 1,
                runtime_state: morino_domain::RuntimeState::Dormant,
                unread_activity: false,
            },
            native: NativeSessionRef::opaque("memory", "exact/雪/handle"),
            binding: None,
        }])
    }
    fn open_saved(
        &self,
        workspace: &Path,
        expected: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        assert!(workspace.is_dir());
        assert_eq!(expected.0, "opaque-saved");
        assert_eq!(
            native,
            &NativeSessionRef::opaque("memory", "exact/雪/handle")
        );
        self.calls.lock().unwrap().push("open".into());
        Ok(SavedOpening {
            session: if self.foreign {
                SessionId::new("foreign")
            } else {
                expected.clone()
            },
            native: native.clone(),
            binding: None,
            history: SavedHistory {
                batch: HistoryBatch {
                    entries: vec![],
                    leaf_id: Some("independent-leaf".into()),
                    usage: None,
                    hooks: vec![],
                    hook_retention: None,
                },
                selection: RecordedSelection {
                    model: Some(ModelIdentity::new("p", "a")),
                    preceding_model_change: Some(ModelIdentity::new("router", "auto")),
                    thinking: Some(ThinkingLevel::Unknown("future".into())),
                    has_messages: true,
                    options: Vec::new(),
                },
                observation: Default::default(),
            },
        })
    }
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        self.calls.lock().unwrap().push("models".into());
        Ok(self
            .initial_catalog
            .clone()
            .unwrap_or_else(read_test_offline_settings))
    }
    fn cached_model_catalog(&self, _: &Path) -> Option<ModelCatalog> {
        self.cached_catalog.lock().unwrap().clone()
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
}

#[test]
fn injected_catalog_opens_opaque_saved_handle_without_pi_files_or_runtime() {
    let catalog = Arc::new(MemoryCatalog::default());
    let mut h = harness_with_catalog_policy(None, None, None, Some(catalog.clone()));
    let key = h.session_key("opaque-saved");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert!(resource.summary().session_file.is_none());
    assert_eq!(
        resource.conversation().leaf_id.as_deref(),
        Some("independent-leaf")
    );
    let recorded = resource.settings.recorded.as_ref().unwrap();
    assert_eq!(
        recorded.preceding_model_change,
        Some(ModelIdentity::new("router", "auto"))
    );
    assert!(recorded.has_messages);
    assert_eq!(
        recorded.thinking,
        Some(ThinkingLevel::Unknown("future".into()))
    );
    assert_eq!(
        h.worker.state.sessions.opening.native[&key.session],
        NativeSessionRef::opaque("memory", "exact/雪/handle")
    );
    assert!(resource.settings.catalog_loaded);
    assert_eq!(
        resource.settings.local.as_ref().unwrap().thinking_level,
        recorded.thinking
    );
    let calls = catalog.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[0].starts_with("discover:"));
    assert!(calls.contains(&"open".into()) && calls.contains(&"models".into()));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    assert_eq!(
        fs::read_dir(h._dir.path().join("sessions"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn injected_catalog_cannot_adopt_a_foreign_opening_identity() {
    let catalog = Arc::new(MemoryCatalog {
        foreign: true,
        ..Default::default()
    });
    let mut h = harness_with_catalog_policy(None, None, None, Some(catalog));
    let key = h.session_key("opaque-saved");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let error = h.worker.session_history(key.clone(), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::ReadFailed);
    assert_eq!(
        error.detail,
        "Saved session identity changed during opening"
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .recorded
            .is_none()
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn local_model_choice_adopts_completed_cached_model_catalog_enrichment() {
    let orchestrator = AvailableModel {
        provider: "agy".into(),
        id: "orchestrator".into(),
        name: "Orchestrator".into(),
        reasoning: false,
        metadata: Default::default(),
    };
    let helium_base = AvailableModel {
        provider: "agy".into(),
        id: "gemini-helium".into(),
        name: "Gemini Helium".into(),
        reasoning: false,
        metadata: Default::default(),
    };
    let base_catalog = ModelCatalog {
        models: vec![orchestrator.clone(), helium_base],
        capabilities: vec![
            ModelCapabilities {
                model: orchestrator.identity(),
                levels: vec![ThinkingLevel::Off],
                default_thinking: ThinkingLevel::Off,
                continuation_thinking: ThinkingLevel::Off,
                virtual_model: false,
            },
            ModelCapabilities {
                model: ModelIdentity::new("agy", "gemini-helium"),
                levels: vec![ThinkingLevel::Off],
                default_thinking: ThinkingLevel::Off,
                continuation_thinking: ThinkingLevel::Off,
                virtual_model: false,
            },
        ],
        default: ModelDefaults {
            model: Some(orchestrator.identity()),
            thinking: None,
        },
        session_options: Vec::new(),
    };
    let helium_enriched = AvailableModel {
        provider: "agy".into(),
        id: "gemini-helium".into(),
        name: "Gemini Helium".into(),
        reasoning: true,
        metadata: Default::default(),
    };
    let enriched_catalog = ModelCatalog {
        models: vec![orchestrator.clone(), helium_enriched],
        capabilities: vec![
            ModelCapabilities {
                model: orchestrator.identity(),
                levels: vec![ThinkingLevel::Off],
                default_thinking: ThinkingLevel::Off,
                continuation_thinking: ThinkingLevel::Off,
                virtual_model: false,
            },
            ModelCapabilities {
                model: ModelIdentity::new("agy", "gemini-helium"),
                levels: vec![
                    ThinkingLevel::Low,
                    ThinkingLevel::Medium,
                    ThinkingLevel::High,
                    ThinkingLevel::Xhigh,
                ],
                default_thinking: ThinkingLevel::High,
                continuation_thinking: ThinkingLevel::High,
                virtual_model: false,
            },
        ],
        default: ModelDefaults {
            model: Some(orchestrator.identity()),
            thinking: None,
        },
        session_options: Vec::new(),
    };
    let catalog = Arc::new(MemoryCatalog {
        initial_catalog: Some(base_catalog),
        ..Default::default()
    });
    let mut h = harness_with_catalog_policy(None, None, None, Some(catalog.clone()));
    let create = h
        .backend
        .command(Command::CreateSession {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionCreated(key))) = create.try_poll().unwrap()
    else {
        panic!("expected created session");
    };
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    h.worker.settle_opening();
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .catalog_loaded
    );

    *catalog.cached_catalog.lock().unwrap() = Some(enriched_catalog);
    let set_model = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Model(ModelChoice::new("agy", "gemini-helium")),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        set_model.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));

    let snapshot = h.worker.session_snapshot(&key).expect("session snapshot");
    let thinking = snapshot
        .settings
        .controls
        .thinking
        .expect("thinking control must appear after adopting cached enrichment");
    assert!(thinking.enabled);
    assert_eq!(thinking.value, "High");
    assert_eq!(
        thinking
            .choices
            .iter()
            .map(|choice| choice.label.as_str())
            .collect::<Vec<_>>(),
        ["Low", "Medium", "High", "Xhigh"]
    );

    let set_thinking = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Thinking(ThinkingChoice("xhigh".into())),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        set_thinking.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let snapshot = h.worker.session_snapshot(&key).expect("session snapshot");
    assert_eq!(
        snapshot.settings.controls.thinking.unwrap().value,
        "Xhigh"
    );
}
