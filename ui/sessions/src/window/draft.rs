//! Rules for a pre-workspace session draft: target derivation, model and
//! thinking selection, initial session title, and confirmed handoff state.
use octarium_api::{
    BackendId, ServiceId,
    commands::{InitialModel, ModelChoice, SessionInitialState, SettingsIntent, ThinkingChoice},
    snapshots::{ProjectAgentSettings, SettingsSnapshot},
    workspace::drafts::{
        WorkspaceDraftAgent, WorkspaceDraftModel, WorkspaceDraftSettings, WorkspaceDraftTarget,
    },
};
use octarium_domain::workspace::ProjectId;

/// A project switch never carries the old project's advertised settings. The
/// prior agent key is retained until discovery advertises one for the new
/// project, so the saved target still identifies the explicit choice.
pub fn retarget(
    target: WorkspaceDraftTarget,
    backend: BackendId,
    project: ProjectId,
) -> WorkspaceDraftTarget {
    if target.backend == backend && target.project == project {
        return target;
    }
    WorkspaceDraftTarget {
        worktree_base: None,
        backend,
        project,
        agent: target.agent,
        settings: WorkspaceDraftSettings::default(),
    }
}

/// Derive the default target for a project from advertised agent settings and
/// any prior target saved on the same project.
pub fn default_target(
    backend: BackendId,
    project: ProjectId,
    prior: Option<&WorkspaceDraftTarget>,
    settings: &ProjectAgentSettings,
) -> Option<WorkspaceDraftTarget> {
    let same_project =
        prior.is_some_and(|target| target.backend == backend && target.project == project);
    let agent = if same_project {
        prior.unwrap().agent.clone()
    } else {
        let option = settings
            .agents
            .iter()
            .find(|option| option.key == settings.selected_agent && option.available)
            .or_else(|| settings.agents.iter().find(|option| option.available))?;
        WorkspaceDraftAgent::Session {
            agent: option.key.clone(),
        }
    };
    let prior_settings = same_project
        .then(|| prior.map(|target| target.settings.clone()))
        .flatten()
        .unwrap_or_default();
    let displayed = settings.settings.displayed();
    let model = prior_settings.model.or_else(|| {
        displayed
            .and_then(|selection| selection.model.as_ref())
            .map(|choice| WorkspaceDraftModel {
                provider: choice.provider.clone(),
                id: choice.id.clone(),
            })
    });
    let thinking = prior_settings.thinking.or_else(|| {
        displayed.and_then(|selection| selection.thinking.as_ref().map(|choice| choice.0.clone()))
    });
    let options = if same_project {
        prior_settings.options
    } else {
        Vec::new()
    };
    Some(WorkspaceDraftTarget {
        worktree_base: prior
            .filter(|_| same_project)
            .and_then(|p| p.worktree_base.clone()),
        backend,
        project,
        agent,
        settings: WorkspaceDraftSettings {
            model,
            thinking,
            options,
        },
    })
}

pub fn agent_label(agent: &WorkspaceDraftAgent) -> String {
    match agent {
        WorkspaceDraftAgent::Session { agent } => agent.clone(),
        WorkspaceDraftAgent::Terminal { product } => product.name().to_string(),
    }
}

pub fn selected_model(target: Option<&WorkspaceDraftTarget>) -> Option<ModelChoice> {
    target?
        .settings
        .model
        .as_ref()
        .map(|model| ModelChoice::new(&model.provider, &model.id))
}

pub fn thinking_levels<'a>(
    settings: &'a SettingsSnapshot,
    target: Option<&WorkspaceDraftTarget>,
) -> &'a [ThinkingChoice] {
    let Some(model) = selected_model(target) else {
        return &[];
    };
    settings
        .model_option(&model)
        .filter(|option| {
            option.reasoning || option.levels.as_slice() != [ThinkingChoice("off".into())]
        })
        .map_or(&[], |model| model.levels.as_slice())
}

/// ACP levels are opaque product values; the selected model's own reasoning
/// declaration is what makes them pickable, not a canonical level name.
pub fn thinking_enabled(
    settings: &SettingsSnapshot,
    target: Option<&WorkspaceDraftTarget>,
    level: &ThinkingChoice,
) -> bool {
    let reasoning = selected_model(target)
        .and_then(|model| settings.model_option(&model))
        .is_some_and(|option| option.reasoning);
    reasoning || level.known_label().is_some()
}

/// Both the workspace and its first session start with this title, leaving
/// room for a project-local suffix.
pub fn initial_title(text: &str) -> String {
    let mut title = octarium_domain::session::catalog::display_title(text)
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    title.truncate(title.floor_char_boundary(232));
    let title = title.trim_end();
    if title.is_empty() {
        "Untitled session".into()
    } else {
        title.into()
    }
}

/// Validate a draft target against its confirmed settings discovery and produce
/// the initial session settings for the first prompt handoff.
pub fn confirmed_session_initial_state(
    target: &WorkspaceDraftTarget,
    scope: (u64, &ServiceId),
    confirmed: Option<&(u64, ServiceId, ProjectId, Option<String>)>,
    discovered: Option<&ProjectAgentSettings>,
    images: bool,
) -> Option<SessionInitialState> {
    let ((request, service, project, selected_agent), settings) = (confirmed?, discovered?);
    let WorkspaceDraftAgent::Session { agent } = &target.agent else {
        return None;
    };
    if *request != scope.0
        || service != scope.1
        || target.backend != service.backend
        || &target.project != project
        || selected_agent.as_ref() != Some(agent)
        || &settings.selected_agent != agent
        || !settings
            .agents
            .iter()
            .any(|option| &option.key == agent && option.available)
    {
        return None;
    }
    let thinking = target.settings.thinking.clone().map(ThinkingChoice);
    let model = match &target.settings.model {
        Some(model) => {
            let option = settings.settings.models.iter().find(|option| {
                option.identity.provider == model.provider
                    && option.identity.id == model.id
                    && (!images || option.supports_image_input)
                    && thinking
                        .as_ref()
                        .is_none_or(|value| option.levels.contains(value))
            })?;
            Some(InitialModel {
                identity: option.identity.clone(),
                name: option.name.clone(),
                reasoning: option.reasoning,
            })
        }
        None if !images && thinking.is_none() => None,
        None => return None,
    };
    let options = target
        .settings
        .options
        .iter()
        .filter(|change| {
            settings
                .settings
                .controls
                .options
                .as_ref()
                .is_some_and(|control| {
                    control.choices.iter().any(|choice| {
                        choice.enabled
                            && matches!(
                                &choice.action,
                                octarium_api::snapshots::SettingAction::Settings(
                                    SettingsIntent::Option(advertised)
                                ) if advertised == *change
                            )
                    })
                })
        })
        .cloned()
        .collect();
    Some(SessionInitialState {
        agent: Some(agent.clone()),
        model,
        thinking,
        options,
        name: None,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use octarium_api::snapshots::{AgentOption, ModelOption, Selection};

    use super::*;

    fn target(project: &Path, backend: &BackendId) -> WorkspaceDraftTarget {
        WorkspaceDraftTarget {
            worktree_base: None,
            backend: backend.clone(),
            project: ProjectId::from_persisted_path(project).unwrap(),
            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
            settings: WorkspaceDraftSettings {
                model: Some(WorkspaceDraftModel {
                    provider: "p".into(),
                    id: "m".into(),
                }),
                thinking: Some("high".into()),
                options: Vec::new(),
            },
        }
    }

    #[test]
    fn retarget_clears_settings_and_preserves_agent() {
        let backend = BackendId::parse("b").unwrap();
        let old = target(Path::new("/a"), &backend);
        let next = ProjectId::from_persisted_path(Path::new("/b")).unwrap();
        let moved = retarget(old.clone(), backend.clone(), next.clone());
        assert_eq!(moved.project, next);
        assert_eq!(moved.agent, old.agent);
        assert_eq!(moved.settings, WorkspaceDraftSettings::default());
        assert_eq!(retarget(old.clone(), backend, old.project.clone()), old);
    }

    #[test]
    fn default_target_picks_first_available_and_fills_displayed_settings() {
        let backend = BackendId::parse("b").unwrap();
        let project = ProjectId::from_persisted_path(Path::new("/a")).unwrap();
        let settings = ProjectAgentSettings::new(
            vec![
                AgentOption::new("down", "Down", false, Some("missing".into())),
                AgentOption::new("up", "Up", true, None),
            ],
            "down",
            SettingsSnapshot {
                models: vec![ModelOption {
                    identity: ModelChoice::new("p", "m"),
                    name: "M".into(),
                    reasoning: true,
                    context_window: None,
                    levels: vec![ThinkingChoice("medium".into())],
                    supports_image_input: false,
                }],
                local: Some(Selection {
                    model: Some(ModelChoice::new("p", "m")),
                    selected_model: None,
                    thinking: Some(ThinkingChoice("medium".into())),
                }),
                ..SettingsSnapshot::default()
            },
        );
        let derived = default_target(backend, project, None, &settings).unwrap();
        assert_eq!(agent_label(&derived.agent), "up");
        assert_eq!(
            derived.settings.model,
            Some(WorkspaceDraftModel {
                provider: "p".into(),
                id: "m".into()
            })
        );
        assert_eq!(derived.settings.thinking.as_deref(), Some("medium"));
    }

    #[test]
    fn initial_title_normalizes_whitespace_and_handles_empty() {
        assert_eq!(initial_title("  hello\n\tworld  "), "hello world");
        assert_eq!(initial_title("   "), "Untitled session");
        assert!(initial_title(&"界".repeat(100)).len() <= 232);
    }

    #[test]
    fn confirmed_session_initial_state_enforces_image_capability() {
        let backend = BackendId::parse("b").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 3,
        };
        let mut target = target(Path::new("/a"), &backend);
        target.settings.thinking = None;
        let discovered = ProjectAgentSettings::new(
            vec![AgentOption::new("pi", "Pi", true, None)],
            "pi",
            SettingsSnapshot {
                models: vec![ModelOption {
                    identity: ModelChoice::new("p", "m"),
                    name: "M".into(),
                    reasoning: false,
                    context_window: None,
                    levels: Vec::new(),
                    supports_image_input: false,
                }],
                ..SettingsSnapshot::default()
            },
        );
        let confirmed = (
            1,
            service.clone(),
            target.project.clone(),
            Some("pi".into()),
        );
        assert!(
            confirmed_session_initial_state(
                &target,
                (1, &service),
                Some(&confirmed),
                Some(&discovered),
                false
            )
            .is_some()
        );
        assert!(
            confirmed_session_initial_state(
                &target,
                (1, &service),
                Some(&confirmed),
                Some(&discovered),
                true
            )
            .is_none()
        );
    }
}

pub struct FirstSendReadiness {
    pub draft_active: bool,
    pub controls_available: bool,
    pub sending: bool,
    pub importing_attachments: bool,
    pub worktree_ready: bool,
    pub adding_project: bool,
    pub creation_blocked: bool,
    pub save_error: bool,
}

impl FirstSendReadiness {
    pub fn admits(self) -> bool {
        self.draft_active
            && self.controls_available
            && !self.sending
            && !self.importing_attachments
            && self.worktree_ready
            && !self.adding_project
            && !self.creation_blocked
            && !self.save_error
    }
}

pub type PendingDraft = Option<(crate::controller::creation::FirstPromptReceipt, u64)>;

#[derive(Debug, PartialEq, Eq)]
pub enum DraftSettlement {
    Keep,
    Reset,
}

pub fn settle_submission(
    pending: &mut PendingDraft,
    draft_revision: u64,
    owns_navigation: impl FnOnce(&crate::controller::creation::FirstPromptReceipt) -> bool,
    composing: impl FnOnce() -> bool,
) -> Option<DraftSettlement> {
    use octarium_sync::PoisonExt;

    let (receipt, submitted_revision) = pending.as_ref()?;
    let delivered = (*receipt.lock_or_recover())?;
    // The submitted contents remain on screen until the window hands off.
    if delivered && owns_navigation(receipt) {
        return None;
    }
    let reset = delivered && draft_revision == *submitted_revision;
    // A composition can commit a new edit. Don't retire this local wait or
    // clear anything until the editor has published that edit and unpinned.
    if reset && composing() {
        return None;
    }
    pending.take();
    Some(if reset {
        DraftSettlement::Reset
    } else {
        DraftSettlement::Keep
    })
}

#[cfg(test)]
mod option_tests {
    use std::path::Path;

    use super::*;
    use octarium_api::snapshots::AgentOption;
    use octarium_domain::session::settings::{
        SessionOption, SessionOptionChange, SessionOptionChoice,
    };

    fn target(project: &Path, backend: &BackendId) -> WorkspaceDraftTarget {
        WorkspaceDraftTarget {
            worktree_base: None,
            backend: backend.clone(),
            project: ProjectId::from_persisted_path(project).unwrap(),
            agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
            settings: WorkspaceDraftSettings::default(),
        }
    }

    #[test]
    fn confirmed_initial_state_carries_only_advertised_permission_options() {
        let backend = BackendId::parse("b").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 3,
        };
        let project = ProjectId::from_persisted_path(Path::new("/a")).unwrap();
        let mut target = target(Path::new("/a"), &backend);
        target.settings.options = vec![
            SessionOptionChange::new("permission", "auto"),
            SessionOptionChange::new("stale", "gone"),
        ];
        let option = SessionOption::new(
            "permission",
            "Permission",
            "safe",
            vec![
                SessionOptionChoice::new("safe", "Safe"),
                SessionOptionChoice::new("auto", "Auto"),
            ],
        )
        .with_details(None, Some("mode".into()));
        let mut settings = SettingsSnapshot::default();
        settings.controls.options =
            octarium_api::snapshots::offline_options_control(std::slice::from_ref(&option), &[]);
        let discovered = ProjectAgentSettings::new(
            vec![AgentOption::new("pi", "Pi", true, None)],
            "pi",
            settings,
        );
        let confirmed = (1, service.clone(), project.clone(), Some("pi".to_owned()));
        let initial = confirmed_session_initial_state(
            &target,
            (1, &service),
            Some(&confirmed),
            Some(&discovered),
            false,
        )
        .expect("initial state");
        assert_eq!(
            initial.options,
            vec![SessionOptionChange::new("permission", "auto")]
        );
        assert_eq!(discovered.selected_agent, "pi");
        assert_eq!(service.epoch, 3);
        assert_eq!(project, target.project);
    }
}
