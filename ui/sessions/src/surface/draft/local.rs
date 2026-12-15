//! One pre-workspace document per logical client window. Its save loop belongs
//! to the host so leaving the page doesn't cancel an admitted edit.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::{
    WorkspaceKey,
    workspace::drafts::{
        WorkspaceDraftContent, WorkspaceDraftId, WorkspaceDraftPersistence,
        WorkspaceDraftProjectSelection,
    },
};
use octarium_i18n::message::MessageId;
use octarium_ui_core::store::WorkspaceDraftStore;
use octarium_ui_kit::style;
use octarium_ui_surface::plugin::HostBridge;

use super::catalog::{self, DraftOrigin};
use crate::composer::view::{
    ComposerPickerKind, ComposerPickerOption, DraftAttachment, PickerAction, draft_target_picker,
};

mod delivery;
mod registration;
pub use delivery::DraftSubmission;
pub use registration::{DraftRegistration, RegistrationHost};
type Slot = Rc<RefCell<Option<(WorkspaceDraftStore, WorkspaceDraftId, u64)>>>;
pub struct LocalDraft {
    owner: Owner,
    hosts: Memo<Vec<DraftHost>>,
    chosen_host: Signal<Option<octarium_api::BackendId>>,
    slot: Slot,
    durable: Signal<u64>,
    installed: Signal<bool>,
    pending: Signal<Option<delivery::Pending>>,
    queued: RefCell<Option<DraftSubmission>>,
    pub(in crate::surface) sending: Signal<bool>,
    pub(in crate::surface) feedback: Signal<Option<String>>,
    pub(super) projects: Memo<Vec<(String, DraftOrigin)>>,
    pub(in crate::surface) ready: Signal<bool>,
    pub(in crate::surface) error: Signal<Option<String>>,
    content: Signal<WorkspaceDraftContent>,
    dirty: Signal<u64>,
    pub(in crate::surface) selection: Signal<Option<WorkspaceDraftProjectSelection>>,
}

pub use octarium_ui_core::runtime::draft::{DraftHost, DraftHostChoice, DraftWorkspaceCreation};

pub struct DraftHostManage {
    pub add: Rc<dyn Fn()>,
    pub offline: Memo<Vec<DraftHostChoice>>,
}

pub type DraftWorkspaceCreateFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(WorkspaceKey, u64), String>>>>;
pub type DraftWorkspaceCreateFn = Rc<dyn Fn(DraftWorkspaceCreation) -> DraftWorkspaceCreateFuture>;

pub struct DraftWorkspaceCreator(pub DraftWorkspaceCreateFn);

impl LocalDraft {
    pub fn open(root: std::path::PathBuf, hosts: Memo<Vec<DraftHost>>) -> Rc<Self> {
        let projects = computed(move || {
            hosts.with(|rows| {
                rows.iter()
                    .flat_map(|h| h.projects.iter().cloned())
                    .collect::<Vec<_>>()
            })
        });
        let state = Rc::new(Self {
            owner: Owner::current(),
            hosts,
            chosen_host: signal(None),
            projects,
            slot: Default::default(),
            durable: signal(0),
            installed: signal(false),
            pending: signal(None),
            queued: Default::default(),
            sending: signal(false),
            feedback: signal(None),
            ready: signal(false),
            error: signal(None),
            content: signal(Default::default()),
            dirty: signal(0),
            selection: signal(None),
        });
        let local = state.clone();
        let durable = state.durable;
        let writing = signal(false);
        let slot = state.slot.clone();
        let loaded = slot.clone();
        spawn(async move {
            let result = async {
                let store = nsh_core::element::blocking(move || WorkspaceDraftStore::open(&root))
                    .await
                    .map_err(|_| "Workspace draft reader stopped".to_owned())?
                    .map_err(|e| e.to_string())?;
                let doc = store
                    .load(store.primary_window())
                    .map_err(|e| e.to_string())?
                    .await
                    .map_err(|e| e.to_string())?;
                let (draft, revision, content, pending) = match doc {
                    Some(doc) => (
                        doc.draft,
                        doc.revision,
                        doc.content,
                        doc.intent.map(delivery::Pending::from),
                    ),
                    None => (
                        WorkspaceDraftId::generate().map_err(|e| e.to_string())?,
                        0,
                        WorkspaceDraftContent::default(),
                        None,
                    ),
                };
                Ok::<_, String>((store, draft, revision, content, pending))
            }
            .await;
            match result {
                Ok((store, draft, revision, content, pending))
                    if local.ready.try_get().is_some() =>
                {
                    *loaded.borrow_mut() = Some((store, draft, revision));
                    local.selection.set(
                        content
                            .project_selection
                            .clone()
                            .or_else(|| {
                                content
                                    .target
                                    .as_ref()
                                    .map(|t| WorkspaceDraftProjectSelection {
                                        backend: t.backend.clone(),
                                        project: t.project.clone(),
                                    })
                            })
                            .or_else(|| pending.as_ref().map(|p| p.project.clone())),
                    );
                    local.pending.set(pending);
                    local.content.set(content);
                    local.ready.set(true);
                }
                Err(err) => {
                    local.error.try_set(Some(err));
                }
                _ => {}
            }
        });
        let local = state.clone();
        effect(move || {
            if !local.ready.get() || writing.get() || local.error.get().is_some() {
                return;
            }
            let seq = local.dirty.get();
            if seq == durable.get() {
                return;
            }
            let Some((store, draft, revision)) = slot.borrow().clone() else {
                return;
            };
            let content = local.content.get_untracked();
            let job = store.save(store.primary_window(), draft, revision, content);
            let slot = slot.clone();
            let error = local.error;
            writing.set(true);
            spawn(async move {
                let result = match job {
                    Ok(job) => job.await,
                    Err(e) => Err(e),
                };
                match result {
                    Ok(Some(doc)) => {
                        if let Some(last) = slot.borrow_mut().as_mut() {
                            last.2 = doc.revision;
                        }
                        durable.try_set(seq);
                    }
                    Ok(None) => {
                        error.try_set(Some("Missing workspace draft receipt".into()));
                    }
                    Err(e) => {
                        error.try_set(Some(e.to_string()));
                    }
                }
                writing.try_set(false);
            });
        });
        state
    }
    pub(in crate::surface) fn initial(&self) -> (String, Vec<DraftAttachment>) {
        let payload = self.content.get_untracked().payload;
        (
            payload.text,
            payload
                .attachments
                .into_iter()
                .enumerate()
                .map(|(i, attachment)| DraftAttachment {
                    occurrence: i as u64 + 1,
                    attachment,
                })
                .collect(),
        )
    }
    fn update(&self, edit: impl FnOnce(&mut WorkspaceDraftContent)) {
        if self.sending.get_untracked() {
            return;
        }
        self.content.update(edit);
        self.dirty.update(|v| *v += 1);
    }
    pub(in crate::surface) fn text(&self, text: String) {
        self.update(|d| d.payload.text = text);
    }
    pub(in crate::surface) fn attachments(&self, entries: &[DraftAttachment]) {
        self.update(|d| {
            d.payload.attachments = entries.iter().map(|e| e.attachment.clone()).collect()
        });
    }
    pub(in crate::surface) fn clear_payload(&self) {
        self.update(|d| {
            d.payload.text.clear();
            d.payload.attachments.clear();
        });
    }
    pub(in crate::surface) fn start_workspace_send(
        self: &Rc<Self>,
        creator: Rc<DraftWorkspaceCreator>,
        creation: DraftWorkspaceCreation,
        on_created: impl FnOnce(WorkspaceKey, u64) + 'static,
    ) {
        if self.sending.get_untracked() {
            return;
        }
        self.feedback.set(None);
        self.sending.set(true);
        let state = self.clone();
        let future = (creator.0)(creation);
        let mut on_created = Some(on_created);
        self.owner.run(|| {
            spawn(async move {
                let result = future.await;
                if state.sending.try_get().is_none() {
                    return;
                }
                batch(|| match result {
                    Ok((workspace_key, select_request)) => {
                        if let Some(callback) = on_created.take() {
                            callback(workspace_key, select_request);
                        }
                        state.sending.set(false);
                        state.error.set(None);
                        state.feedback.set(None);
                        state.clear_payload();
                    }
                    Err(err) => {
                        state.feedback.set(Some(err));
                        state.sending.set(false);
                    }
                });
            });
        });
    }
    pub fn select_project(&self, selection: WorkspaceDraftProjectSelection) -> bool {
        if self.sending.get_untracked() || self.pending.with_untracked(Option::is_some) {
            return false;
        }
        batch(|| {
            self.chosen_host.set(Some(selection.backend.clone()));
            self.selection.set(Some(selection.clone()));
            self.update(|d| {
                d.target = None;
                d.project_selection = Some(selection);
            });
        });
        true
    }
    pub(in crate::surface) fn settings(self: &Rc<Self>, host: &HostBridge) -> catalog::Controls {
        let selection = self.selection;
        let projects = self.projects;
        let origin = computed(move || {
            let choice = selection.get()?;
            projects.with(|rows| {
                rows.iter()
                    .find(|(_, row)| {
                        row.registry.backend == choice.backend && row.project == choice.project
                    })
                    .map(|(_, row)| row.clone())
            })
        });
        // The first available project is only a default. Never redirect a
        // restored selection when a project is archived or a host changes.
        let local = self.clone();
        effect(move || {
            if selection.get().is_some() || local.chosen_host.get().is_some() {
                return;
            }
            if let Some((_, row)) = local
                .hosts
                .with(|rows| rows.first().and_then(|h| h.projects.first()).cloned())
            {
                let selected = WorkspaceDraftProjectSelection {
                    backend: row.registry.backend,
                    project: row.project,
                };
                selection.set(Some(selected.clone()));
                local.update(|doc| doc.project_selection = Some(selected));
            }
        });
        let target = signal(self.content.with_untracked(|doc| doc.target.clone()));
        let local = self.clone();
        effect(move || {
            let Some(next) = target.get() else { return };
            if selection.with(|choice| {
                choice
                    .as_ref()
                    .is_some_and(|s| s.backend == next.backend && s.project == next.project)
            }) && local
                .content
                .with_untracked(|d| d.target.as_ref() != Some(&next))
            {
                local.update(|d| {
                    d.project_selection = None;
                    d.target = Some(next);
                });
            }
        });
        catalog::Controls::discover(host, origin, target)
    }
    pub(super) fn heading(&self, host: &HostBridge) -> impl IntoElement {
        use octarium_ui_kit::style::{ModernStyled, typography};
        let selection = self.selection;
        use octarium_i18n::message::UiValue;
        let hosts = self.hosts;
        let copy = host.snapshot.locale;
        let title = text(move || {
            let selected = selection.get();
            let names = hosts.with(|rows| {
                let selected = selected.as_ref()?;
                let host = rows
                    .iter()
                    .find(|h| h.registry.backend == selected.backend)?;
                let (name, _) = host
                    .projects
                    .iter()
                    .find(|(_, p)| p.project == selected.project)?;
                Some((host.label.clone(), name.clone()))
            });
            copy.with(|i| match names {
                Some((label, name)) => i.borrow_mut().tr(
                    MessageId::WorkspaceDraftHero,
                    &[
                        ("host", UiValue::Text(label)),
                        ("project", UiValue::Text(name)),
                    ],
                ),
                None => i.borrow_mut().tr(MessageId::WorkspaceDraftTitle, &[]),
            })
        })
        .modern_type(typography::HEADING)
        .font_weight(style::weight::STRONG)
        .text_color(style::color(style::ColorRole::Text))
        .truncate();
        view()
            .flex_col()
            .min_w(px(0.))
            .gap(px(style::space::SM))
            .child(title)
            .child(
                text(move || {
                    copy.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDraftSubtitle, &[]))
                })
                .modern_type(typography::SECONDARY)
                .text_color(style::color(style::ColorRole::Quiet)),
            )
    }
    fn backend(&self) -> Option<octarium_api::BackendId> {
        self.selection
            .get()
            .map(|s| s.backend)
            .or_else(|| self.chosen_host.get())
            .or_else(|| {
                self.hosts
                    .with(|rows| rows.first().map(|h| h.registry.backend.clone()))
            })
    }
    pub(in crate::surface) fn host_picker(
        self: Rc<Self>,
        host: &HostBridge,
        settings: catalog::Controls,
    ) -> impl IntoElement {
        let hosts = self.hosts;
        let current = computed({
            let local = self.clone();
            move || local.backend()
        });
        let copy = host.snapshot.locale;
        let sending = self.sending;
        let manage = host.service::<DraftHostManage>();
        let manage_inventory = manage.clone();
        let has_manage = manage.is_some();
        let manage_add = manage;
        draft_target_picker(
            ComposerPickerKind::Options,
            copy,
            move || copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorContextHost, &[])),
            move || {
                hosts
                    .with(|rows| {
                        rows.iter()
                            .find(|h| Some(&h.registry.backend) == current.get().as_ref())
                            .map(|h| h.label.clone())
                    })
                    .or_else(|| current.get().map(|b| b.as_str().to_owned()))
                    .unwrap_or_else(|| {
                        copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorContextHost, &[]))
                    })
            },
            move || {
                let live = hosts.get();
                let mut items: Vec<ComposerPickerOption> = live
                    .iter()
                    .cloned()
                    .map(|h| {
                        let local = self.clone();
                        let service = h.registry;
                        ComposerPickerOption {
                            id: service.backend.as_str().to_owned(),
                            label: h.label.clone(),
                            mark: None,
                            description: None,
                            tooltip: None,
                            aria_label: Some(h.label),
                            group: None,
                            selected: current.get().as_ref() == Some(&service.backend),
                            enabled: Rc::new(move || !sending.get()),
                            select: Rc::new(move || {
                                if sending.get_untracked()
                                    || current.get_untracked().as_ref() == Some(&service.backend)
                                {
                                    return;
                                }
                                let Some(first) = hosts.with_untracked(|rows| {
                                    rows.iter().find(|h| h.registry == service).map(|h| {
                                        h.projects.first().map(|(_, row)| {
                                            WorkspaceDraftProjectSelection {
                                                backend: service.backend.clone(),
                                                project: row.project.clone(),
                                            }
                                        })
                                    })
                                }) else {
                                    return;
                                };
                                batch(|| {
                                    settings.reset();
                                    local.chosen_host.set(Some(service.backend.clone()));
                                    local.selection.set(first.clone());
                                    local.update(|d| {
                                        d.target = None;
                                        d.project_selection = first;
                                    });
                                });
                            }),
                        }
                    })
                    .collect();
                if let Some(manage) = &manage_inventory {
                    for item in manage.offline.get() {
                        if item.backend.as_ref().is_some_and(|backend| {
                            live.iter().any(|h| &h.registry.backend == backend)
                        }) {
                            continue;
                        }
                        items.push(ComposerPickerOption {
                            id: item.key,
                            label: item.label.clone(),
                            mark: None,
                            description: item.description,
                            tooltip: None,
                            aria_label: Some(item.label),
                            group: None,
                            selected: current.get().is_some() && current.get() == item.backend,
                            enabled: Rc::new(|| false),
                            select: Rc::new(|| {}),
                        });
                    }
                }
                items
            },
            move || {
                octarium_ui_kit::badge::connection_dot(move || {
                    hosts.with(|rows| {
                        rows.iter()
                            .any(|h| Some(&h.registry.backend) == current.get().as_ref())
                    })
                })
                .into_element()
            },
            PickerAction {
                label: MessageId::NavigatorHostAdd,
                icon: "plus",
                enabled: Rc::new(move || has_manage && !sending.get()),
                select: Rc::new(move || {
                    if !sending.get_untracked()
                        && let Some(manage) = &manage_add
                    {
                        (manage.add)();
                    }
                }),
            },
        )
    }
    pub(super) fn picker(
        self: Rc<Self>,
        host: &HostBridge,
        settings: catalog::Controls,
        add: crate::composer::view::PickerAction,
    ) -> impl IntoElement {
        let local = self.clone();
        let projects = computed(move || {
            let backend = local.backend();
            local.hosts.with(|rows| {
                rows.iter()
                    .find(|h| Some(&h.registry.backend) == backend.as_ref())
                    .map(|h| h.projects.clone())
                    .unwrap_or_default()
            })
        });
        let sending = self.sending;
        let choice = self.selection;
        let copy = host.snapshot.locale;
        crate::composer::view::draft_target_picker(
            ComposerPickerKind::Project,
            copy,
            move || copy.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDraftProject, &[])),
            move || {
                projects.with(|rows| {
                    rows.iter()
                        .find(|(_, r)| {
                            choice.with(|s| {
                                s.as_ref().is_some_and(|s| {
                                    s.backend == r.registry.backend && s.project == r.project
                                })
                            })
                        })
                        .map(|(name, _)| name.clone())
                        .unwrap_or_else(|| {
                            copy.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDraftProject, &[]))
                        })
                })
            },
            move || {
                projects
                    .get()
                    .into_iter()
                    .map(|(label, row)| {
                        let local = self.clone();
                        let path = row.project.as_path().display().to_string();
                        let selected = WorkspaceDraftProjectSelection {
                            backend: row.registry.backend.clone(),
                            project: row.project.clone(),
                        };
                        ComposerPickerOption {
                            id: path.clone(),
                            label,
                            mark: None,
                            description: Some(path),
                            tooltip: None,
                            aria_label: None,
                            group: None,
                            selected: choice.get().as_ref() == Some(&selected),
                            enabled: Rc::new(|| true),
                            select: Rc::new(move || {
                                if sending.get_untracked()
                                    || choice.get_untracked().as_ref() == Some(&selected)
                                    || !projects
                                        .with_untracked(|rows| rows.iter().any(|(_, r)| *r == row))
                                {
                                    return;
                                }
                                local.choose_project(settings, selected.clone());
                            }),
                        }
                    })
                    .collect()
            },
            || {
                style::icon("folder")
                    .size(px(style::dimension::MENU_ICON))
                    .text_color(style::color(style::ColorRole::Muted))
                    .into_element()
            },
            add,
        )
    }
}
