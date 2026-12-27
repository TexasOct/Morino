//! Read the selected project's advertised settings through the workspace worker.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use choices::{
    SettingsRequest, agent_choices, model_choices, model_value, options_choices, options_value,
    thinking_choices,
};
use morino_api::{
    WorkspaceKey,
    commands::{SessionInitialState, ThinkingChoice},
    snapshots::ProjectAgentSettings,
    workspace::drafts::WorkspaceDraftTarget,
};
use morino_plugin_sdk::i18n::I18n;
use morino_ui_kit::{self as ui_kit, design::FeedbackLevel, style};
use morino_ui_surface::plugin::{FailureDisposition, HostBridge, HostCommand, RequestKind};
use nsh_core::prelude::*;

use super::super::worker::SessionBinding;
use crate::{
    composer::view::{ComposerPickerKind, PickerSearch, composer_pill_picker, settings_picker},
    window::draft::{self, agent_label, thinking_levels},
};

mod checkout;
mod choices;

pub use checkout::{BranchQuery, DraftBranch};

/// A single request. Polling consumes only its original receipt.
pub struct SettingsQuery {
    pub poll: Box<dyn Fn() -> Option<Result<ProjectAgentSettings, String>>>,
}

pub use morino_ui_core::runtime::draft::DraftOrigin;
pub type Discover = dyn Fn(DraftOrigin, Option<String>) -> Result<SettingsQuery, String>;
pub type Branches = dyn Fn(DraftOrigin) -> Result<BranchQuery, String>;
/// The workspace owner supplies project identity and the registry transport.
pub struct DraftCatalog {
    pub origin: Memo<Option<DraftOrigin>>,
    pub discover: Rc<Discover>,
    pub branches: Rc<Branches>,
}
type Locale = ReadSignal<Rc<RefCell<I18n>>>;
fn tr(copy: Locale, id: impl Into<morino_plugin_sdk::i18n::message::MessageRef>) -> String {
    let id = id.into();
    copy.with(|i| i.borrow_mut().tr_ref(id, &[]))
}

#[derive(Clone)]
enum Discovery {
    Idle,
    Loading,
    Ready(Rc<ProjectAgentSettings>),
    Failed(String),
}

impl PartialEq for Discovery {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Idle, Self::Idle) | (Self::Loading, Self::Loading) => true,
            (Self::Failed(left), Self::Failed(right)) => left == right,
            // Every accepted settings snapshot is a fresh observation.
            (Self::Ready(_), Self::Ready(_)) => false,
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct DiscoveryKey {
    origin: DraftOrigin,
    agent: Option<String>,
}

#[derive(Clone)]
struct DiscoverySnapshot {
    origin: DraftOrigin,
    requested_agent: Option<String>,
    confirmed: Option<SettingsRequest>,
    state: Discovery,
}

impl DiscoverySnapshot {
    fn loading(key: &DiscoveryKey) -> Self {
        Self {
            origin: key.origin.clone(),
            requested_agent: key.agent.clone(),
            confirmed: None,
            state: Discovery::Loading,
        }
    }

    fn failed(key: &DiscoveryKey, message: String) -> Self {
        Self {
            origin: key.origin.clone(),
            requested_agent: key.agent.clone(),
            confirmed: None,
            state: Discovery::Failed(message),
        }
    }

    fn ready(
        key: &DiscoveryKey,
        confirmed: SettingsRequest,
        settings: ProjectAgentSettings,
    ) -> Self {
        Self {
            origin: key.origin.clone(),
            requested_agent: key.agent.clone(),
            confirmed: Some(confirmed),
            state: Discovery::Ready(Rc::new(settings)),
        }
    }

    fn accepts(&self, key: &DiscoveryKey) -> bool {
        self.origin == key.origin
            && (self.requested_agent == key.agent
                || self
                    .confirmed
                    .as_ref()
                    .is_some_and(|(_, _, _, agent)| *agent == key.agent))
    }
}

#[derive(Clone, Copy)]
pub(in crate::surface) struct Controls {
    origin: Memo<Option<DraftOrigin>>,
    target: Signal<Option<WorkspaceDraftTarget>>,
    discovery: Memo<Discovery>,
    confirmed: Memo<Option<SettingsRequest>>,
    copy: Locale,
}

impl Controls {
    pub fn new(state: Rc<SessionBinding>, host: &HostBridge, key: &WorkspaceKey) -> Self {
        let scope = state.scope;
        let target = signal(
            state
                .drafts
                .documents
                .borrow()
                .get(key)
                .and_then(|doc| doc.target.clone()),
        );
        let key = key.clone();
        let persist = key.clone();
        let source = host
            .service::<DraftCatalog>()
            .map(|provider| provider.origin);
        let origin = computed(move || {
            let active = scope.get();
            source?.get().filter(|current| {
                current.workspace.as_ref() == Some(&key)
                    && active.workspace.as_ref() == Some(&key)
                    && current.registry.backend == key.backend
                    && active.request == current.request
                    && active.service.is_some()
            })
        });
        effect(move || {
            let choice = target.get();
            if let Some(value) = choice {
                state
                    .drafts
                    .documents
                    .borrow_mut()
                    .entry(persist.clone())
                    .or_default()
                    .target = Some(value);
            }
        });
        Self::discover(host, origin, target)
    }

    #[cfg(test)]
    pub(in crate::surface) fn switch_agent_for_test(self, agent: &str) {
        self.target.update(|target| {
            if let Some(target) = target {
                target.agent = morino_api::workspace::drafts::WorkspaceDraftAgent::Session {
                    agent: agent.to_owned(),
                };
                target.settings = Default::default();
            }
        });
    }
    pub(super) fn discover(
        host: &HostBridge,
        origin: Memo<Option<DraftOrigin>>,
        target: Signal<Option<WorkspaceDraftTarget>>,
    ) -> Self {
        let service = host.service::<DraftCatalog>();
        // Re-query only on a scope or agent change. Model and thinking choices stay local.
        let requested =
            computed(move || target.with(|t| t.as_ref().map(|t| agent_label(&t.agent))));
        let query_key = computed(move || {
            Some(DiscoveryKey {
                origin: origin.get()?,
                agent: requested.get(),
            })
        });
        let result = signal_with(None::<DiscoverySnapshot>, SignalEquals::Never);
        let discovery = computed(move || {
            let Some(key) = query_key.get() else {
                return Discovery::Idle;
            };
            result.with(|snapshot| {
                snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.accepts(&key))
                    .map(|snapshot| snapshot.state.clone())
                    .unwrap_or(Discovery::Idle)
            })
        });
        let confirmed = computed(move || {
            let Some(key) = query_key.get() else {
                return None;
            };
            result.with(|snapshot| {
                snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.accepts(&key))
                    .and_then(|snapshot| snapshot.confirmed.clone())
            })
        });
        let generation = Rc::new(Cell::new(0u64));
        let task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
        let endpoint = task.clone();
        cleanup(move || {
            if let Some(handle) = endpoint.borrow_mut().take() {
                handle.cancel();
            }
        });
        let effect_generation = generation.clone();
        effect(move || {
            let key = query_key.get();
            if let Some(handle) = task.borrow_mut().take() {
                handle.cancel();
            }
            let visit = effect_generation.get().wrapping_add(1);
            effect_generation.set(visit);
            let Some(key) = key else {
                return;
            };
            let covered = result.with_untracked(|snapshot| {
                snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.accepts(&key))
            });
            if covered {
                return;
            }
            let Some(provider) = service.clone() else {
                return;
            };
            let task_generation = effect_generation.clone();
            let task_query_key = query_key;
            let task_target = target;
            let handle = spawn(async move {
                if task_generation.get() != visit {
                    return;
                }
                result.set(Some(DiscoverySnapshot::loading(&key)));
                let query = match (provider.discover)(key.origin.clone(), key.agent.clone()) {
                    Ok(query) => query,
                    Err(message) => {
                        result.set(Some(DiscoverySnapshot::failed(&key, message)));
                        return;
                    }
                };
                loop {
                    if task_generation.get() != visit
                        || task_query_key.try_get().flatten().as_ref() != Some(&key)
                    {
                        return;
                    }
                    if let Some(answer) = (query.poll)() {
                        match answer {
                            Err(message) => {
                                result.set(Some(DiscoverySnapshot::failed(&key, message)));
                            }
                            Ok(settings) => {
                                let next = draft::default_target(
                                    key.origin.registry.backend.clone(),
                                    key.origin.project.clone(),
                                    task_target.get_untracked().as_ref(),
                                    &settings,
                                );
                                let mut latched = (
                                    key.origin.request,
                                    key.origin.registry.clone(),
                                    key.origin.project.clone(),
                                    key.agent.clone(),
                                );
                                if latched.3.is_none()
                                    && let Some(resolved_target) = &next
                                    && let morino_api::workspace::drafts::WorkspaceDraftAgent::Session {
                                        agent: resolved,
                                    } = &resolved_target.agent
                                    && resolved == &settings.selected_agent
                                {
                                    // Adopting the returned default agent must not re-trigger discovery.
                                    latched.3 = Some(resolved.clone());
                                }
                                batch(|| {
                                    result.set(Some(DiscoverySnapshot::ready(
                                        &key, latched, settings,
                                    )));
                                    task_target.set(next);
                                });
                            }
                        }
                        return;
                    }
                    nsh_core::element::timer(Duration::from_millis(30)).await;
                }
            });
            *task.borrow_mut() = Some(handle);
        });
        let notify = host.clone();
        let copy = host.snapshot.locale;
        let last_failure = RefCell::new(None::<String>);
        effect(move || {
            let next = match discovery.get() {
                Discovery::Failed(reason) => Some(reason),
                _ => None,
            };
            if *last_failure.borrow() != next {
                if let Some(reason) = &next {
                    let phase = notify.snapshot.link_phase.get_untracked();
                    match morino_ui_surface::plugin::evaluate_error_text(
                        RequestKind::BackgroundRead,
                        reason,
                        phase,
                    ) {
                        FailureDisposition::Silent => {}
                        FailureDisposition::WakeSilently => {
                            notify.dispatch(HostCommand::RequestReconnect);
                        }
                        FailureDisposition::WakeAndNotify(message) => {
                            notify.dispatch(HostCommand::RequestReconnect);
                            notify.dispatch(HostCommand::ShowToast {
                                message,
                                level: FeedbackLevel::Error,
                            });
                        }
                        FailureDisposition::Notify(message) => {
                            notify.dispatch(HostCommand::ShowToast {
                                message,
                                level: FeedbackLevel::Error,
                            });
                        }
                    }
                }
                *last_failure.borrow_mut() = next;
            }
        });
        Self {
            origin,
            target,
            discovery,
            confirmed,
            copy,
        }
    }
    pub fn initial(self, images: bool) -> Option<SessionInitialState> {
        let origin = self.origin.get()?;
        let target = self.target.get();
        match self.discovery.get() {
            Discovery::Ready(settings) => draft::confirmed_session_initial_state(
                target.as_ref()?,
                (origin.request, &origin.registry),
                self.confirmed.get().as_ref(),
                Some(&settings),
                images,
            ),
            Discovery::Loading => None,
            _ if !images && target.is_none() => Some(Default::default()),
            _ => None,
        }
    }
    pub fn hint(self, images: Memo<bool>) -> impl IntoElement {
        let copy = self.copy;
        let note = computed(move || match self.discovery.get() {
            Discovery::Failed(_) => None,
            Discovery::Ready(_) if self.target.get().is_none() => Some(tr(
                copy,
                crate::i18n::SessionsMessage::WorkspaceDraftUnavailable,
            )),
            Discovery::Ready(_) if images.get() && self.initial(true).is_none() => Some(tr(
                copy,
                crate::i18n::SessionsMessage::WorkspaceDraftSendImageModel,
            )),
            _ => None,
        });
        when(
            move || note.get().is_some(),
            move || {
                ui_kit::surface::pane_notice(style::ColorRole::Warning, move || {
                    note.get().unwrap_or_default()
                })
            },
        )
    }
    pub fn origin_snapshot(self) -> Option<DraftOrigin> {
        self.origin.get_untracked()
    }

    pub fn worktree_base(self) -> Option<String> {
        if self.origin.get_untracked().is_some_and(|o| o.isolated) {
            return None;
        }
        self.target
            .with_untracked(|t| t.as_ref().and_then(|t| t.worktree_base.clone()))
    }

    pub fn has_options(self) -> bool {
        self.discovery.with(|d| match d {
            Discovery::Ready(s) => s
                .settings
                .controls
                .options
                .as_ref()
                .is_some_and(|control| !control.choices.is_empty()),
            _ => false,
        })
    }
    pub fn picker(self, kind: ComposerPickerKind) -> impl IntoElement {
        let Self {
            copy,
            discovery,
            target,
            ..
        } = self;
        let loading = move || discovery.with(|d| matches!(d, Discovery::Loading));
        let unavailable = move || {
            discovery.with(|d| {
                let Discovery::Ready(s) = d else {
                    return true;
                };
                match kind {
                    ComposerPickerKind::Agent => s.agents.is_empty(),
                    ComposerPickerKind::Model => s.settings.models.is_empty(),
                    ComposerPickerKind::Options => s
                        .settings
                        .controls
                        .options
                        .as_ref()
                        .is_none_or(|control| control.choices.is_empty()),
                    _ => target.with(|t| thinking_levels(&s.settings, t.as_ref()).is_empty()),
                }
            })
        };
        if kind == ComposerPickerKind::Agent {
            let agent_mark = computed(move || {
                target
                    .get()
                    .and_then(|t| ui_kit::brand::agent_mark(&agent_label(&t.agent)))
            });
            return composer_pill_picker(
                || ComposerPickerKind::Agent,
                copy,
                PickerSearch::new(),
                move || loading() || unavailable(),
                move || tr(copy, crate::i18n::SessionsMessage::WorkspaceDraftAgent),
                move || {
                    if loading() {
                        tr(copy, crate::i18n::SessionsMessage::ComposerLoadingChoices)
                    } else {
                        target
                            .get()
                            .map(|t| agent_label(&t.agent))
                            .unwrap_or_else(|| {
                                tr(copy, crate::i18n::SessionsMessage::WorkspaceDraftAgent)
                            })
                    }
                },
                move || agent_choices(discovery, &self, copy),
                move || agent_mark.get().is_some(),
                move || {
                    dynamic(move || match agent_mark.get() {
                        Some(mark) => ui_kit::brand::composer_mark(mark)
                            .text_color(style::color(style::ColorRole::Body))
                            .into_element(),
                        None => view().into_element(),
                    })
                    .into_element()
                },
            )
            .into_element();
        }
        settings_picker(
            kind,
            copy,
            PickerSearch::new(),
            loading,
            unavailable,
            move || match kind {
                ComposerPickerKind::Agent => target
                    .get()
                    .map(|t| agent_label(&t.agent))
                    .unwrap_or_else(|| tr(copy, crate::i18n::SessionsMessage::WorkspaceDraftAgent)),
                ComposerPickerKind::Model => discovery
                    .with(|d| model_value(d, target.get().as_ref()))
                    .unwrap_or_else(|| tr(copy, crate::i18n::SessionsMessage::WorkspaceDraftModel)),
                ComposerPickerKind::Options => discovery
                    .with(|d| options_value(d, target.get().as_ref()))
                    .unwrap_or_default(),
                _ => target
                    .get()
                    .and_then(|t| t.settings.thinking)
                    .map(|s| ThinkingChoice(s).display_label().to_owned())
                    .unwrap_or_else(|| {
                        tr(copy, crate::i18n::SessionsMessage::WorkspaceDraftThinking)
                    }),
            },
            move || match kind {
                ComposerPickerKind::Agent => agent_choices(discovery, &self, copy),
                ComposerPickerKind::Model => model_choices(discovery, &self),
                ComposerPickerKind::Options => options_choices(discovery, &self),
                _ => thinking_choices(discovery, &self),
            },
        )
        .into_element()
    }
}
