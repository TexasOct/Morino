//! Attach the Files worker mailbox and editor registry to the surface plugin.
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    marker::PhantomData,
    rc::Rc,
    sync::Arc,
};

use nsh_core::prelude::*;
use octarium_api::{BackendError, ServiceId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use octarium_ui_surface::plugin::{
    HandedOffWorker, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
};

use crate::{
    browser::{FilesIntent, FilesScope, FilesView},
    create::{
        coordinator::RootTicket,
        window::{Observation, Registration, Tick},
    },
    editor::Editor,
    plugin::{FilesHandle, FilesPublications},
    runtime::{DraftPersistenceHost, FileCreateCapture, FilesWorkspaceOwner},
    view::files::{CreateTarget, FileCopy},
};

use super::FilesPlugin;

pub(super) type SharedState = Rc<OnceCell<Rc<FilesBinding>>>;

pub(super) trait FilesBackend: 'static {
    fn submit(&self, intent: FilesIntent) -> Result<(), String>;
    fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor>;
    fn retained_editors(&self) -> Option<Vec<Editor>>;
    fn prepare_file_directory(
        &self,
        capture: FileCreateCapture,
        parent_relative: String,
    ) -> Result<RootTicket, BackendError>;
    fn withdraw_file_create(&self);
    fn publications(&self) -> FilesPublications;
    fn image_requests(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>>;
}

impl<O: FilesWorkspaceOwner> FilesBackend for FilesHandle<O> {
    fn submit(&self, intent: FilesIntent) -> Result<(), String> {
        FilesHandle::submit(self, intent)
    }

    fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        FilesHandle::editor(self, workspace)
    }

    fn retained_editors(&self) -> Option<Vec<Editor>> {
        FilesHandle::retained_editors(self)
    }

    fn prepare_file_directory(
        &self,
        capture: FileCreateCapture,
        parent_relative: String,
    ) -> Result<RootTicket, BackendError> {
        FilesHandle::prepare_file_directory(self, capture, parent_relative)
    }

    fn withdraw_file_create(&self) {
        FilesHandle::withdraw_file_create(self);
    }

    fn publications(&self) -> FilesPublications {
        FilesHandle::publications(self)
    }

    fn image_requests(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
        FilesHandle::image_requests(self, workspace)
    }
}

pub(super) struct FilesBinding {
    pub backend: Option<Rc<dyn FilesBackend>>,
    pub scope: Signal<ScopeStamp>,
    pub view: Signal<FilesView>,
    pub editor_error: Signal<Option<String>>,
    pub dirty_files: Signal<HashMap<(WorkspaceKey, WorkspaceFileId), bool>>,
    pub line_jump: Signal<Option<crate::view::editor::DocumentLineJump>>,
    pub create: Registration,
    editor_versions: RefCell<HashMap<WorkspaceKey, (Editor, u64)>>,
}

impl FilesBinding {
    pub(super) fn new(backend: Option<Rc<dyn FilesBackend>>) -> Rc<Self> {
        Rc::new(Self {
            backend,
            scope: signal(ScopeStamp::default()),
            view: signal(FilesView::default()),
            editor_error: signal(None),
            dirty_files: signal(HashMap::new()),
            line_jump: signal(None),
            create: crate::create::window::register(),
            editor_versions: RefCell::new(HashMap::new()),
        })
    }

    pub(super) fn editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        self.backend.as_ref()?.editor(workspace)
    }

    pub(super) fn image_requests(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<Arc<octarium_ui_core::ipc::request::Requests>> {
        self.backend.as_ref()?.image_requests(workspace)
    }

    pub(super) fn submit(&self, intent: FilesIntent) -> Result<(), String> {
        let Some(backend) = &self.backend else {
            return Err("Files worker unavailable".to_owned());
        };
        backend.submit(intent)
    }

    pub(super) fn prepare_file_directory(
        &self,
        capture: FileCreateCapture,
        parent_relative: String,
    ) -> Result<RootTicket, BackendError> {
        let Some(backend) = &self.backend else {
            return Err(BackendError::new(
                octarium_api::ErrorCode::WorkerFailed,
                "Files worker unavailable",
            ));
        };
        backend.prepare_file_directory(capture, parent_relative)
    }

    pub(super) fn is_dirty(
        &self,
        workspace: Option<&WorkspaceKey>,
        file: Option<&WorkspaceFileId>,
    ) -> bool {
        let (Some(workspace), Some(file)) = (workspace, file) else {
            return false;
        };
        self.dirty_files.with(|dirty| {
            dirty
                .get(&(workspace.clone(), file.clone()))
                .copied()
                .unwrap_or(false)
        })
    }

    pub(super) fn create_composing(&self) -> bool {
        self.create
            .active()
            .with_untracked(|form| form.as_ref().is_some_and(|f| f.composing.get_untracked()))
    }

    pub(super) fn create_observation(&self) -> Observation {
        let scope = self.scope.get_untracked();
        Observation {
            connected: scope.service.is_some(),
            composing: self.create_composing(),
            request: scope.request,
            workspace: scope.workspace,
            service: scope.service,
            files: self.view.get_untracked(),
        }
    }

    pub(super) fn create_target_current(&self, service: &ServiceId, target: &CreateTarget) -> bool {
        (self.create.accepts)(self.create_observation(), service, target)
    }

    pub(super) fn poll(&self, scope: &ScopeStamp) {
        let Some(backend) = &self.backend else { return };
        let publications = backend.publications();
        let changed = self.scope.with_untracked(|old| !old.matches(scope));
        let publication = publications.try_take_for_scope(scope).or_else(|| {
            changed
                .then(|| publications.snapshot_for_scope(scope))
                .flatten()
        });
        batch(|| {
            if changed {
                backend.withdraw_file_create();
                self.scope.set(scope.clone());
                self.view.set(FilesView::default());
                self.editor_error.set(None);
                self.line_jump.set(None);
            }
            if let Some(scoped) = publication {
                self.view.set(scoped.value.view);
                self.editor_error.set(scoped.value.editor_error);
            }
            self.sync_dirty_files(backend.as_ref());
            (self.create.tick)(Tick {
                blocked: &|| self.create_composing(),
                current: &|service, target| self.create_target_current(service, target),
                can_restore_focus: &|| !self.create_composing(),
                scope_current: &|candidate| self.scope_is_current(candidate),
                refresh: &|intent| {
                    let _ = backend.submit(intent);
                },
            });
        });
    }

    fn scope_is_current(&self, candidate: &FilesScope) -> bool {
        let scope = self.scope.get_untracked();
        scope.service.is_some()
            && scope.request == candidate.request
            && scope.workspace.as_ref() == Some(&candidate.workspace)
            && self
                .view
                .with_untracked(|view| view.scope.as_ref() == Some(candidate))
    }

    fn sync_dirty_files(&self, backend: &dyn FilesBackend) {
        let Some(editors) = backend.retained_editors() else {
            return;
        };
        let next_versions: HashMap<WorkspaceKey, (Editor, u64)> = editors
            .into_iter()
            .map(|editor| {
                (
                    editor.workspace().clone(),
                    (editor.clone(), editor.view_version()),
                )
            })
            .collect();
        let changed = {
            let previous = self.editor_versions.borrow();
            previous.len() != next_versions.len()
                || next_versions.iter().any(|(key, (editor, version))| {
                    previous.get(key).is_none_or(|(old_editor, old_version)| {
                        old_editor != editor || old_version != version
                    })
                })
        };
        if !changed {
            return;
        }
        let mut dirty = HashMap::new();
        for (workspace, (editor, _)) in &next_versions {
            for doc in editor.view().documents {
                if doc.dirty {
                    dirty.insert((workspace.clone(), doc.file), true);
                }
            }
        }
        *self.editor_versions.borrow_mut() = next_versions;
        if self.dirty_files.get_untracked() != dirty {
            self.dirty_files.set(dirty);
        }
    }

    pub(super) fn inline_create(
        self: &Rc<Self>,
        copy: FileCopy,
    ) -> crate::view::files::InlineCreate {
        let state = self.clone();
        crate::view::files::InlineCreate(Rc::new(move |anchor| {
            let files = state.create.active();
            let form_state = state.clone();
            let check_state = state.clone();
            let depth = anchor.as_ref().map_or(0, |(_, _, depth)| *depth);
            each(
                move || {
                    files.with(|f| {
                        f.as_ref()
                            .filter(|f| {
                                if !f.visible.get() {
                                    return false;
                                }
                                let (scope, key) = f.anchor();
                                if let Some((row_scope, row_key, _)) = &anchor {
                                    return scope == row_scope && key == row_key;
                                }
                                fn contains(
                                    item: &crate::TreeProjectionItem,
                                    key: &crate::TreeProjectionKey,
                                ) -> bool {
                                    &item.key == key
                                        || (item.expanded
                                            && item.children.iter().any(|c| contains(c, key)))
                                }
                                let files_view = check_state.view.get_untracked();
                                *key == crate::TreeProjectionKey::Node(crate::FilesTreePath::Root)
                                    || files_view.scope.as_ref() != Some(scope)
                                    || files_view.tree.as_ref().is_none_or(|root| {
                                        !root.children.iter().any(|item| contains(item, key))
                                    })
                            })
                            .map(|f| f.token.clone())
                            .into_iter()
                            .collect::<Vec<_>>()
                    })
                },
                Rc::as_ptr,
                move |_, _| {
                    let Some(file) = files.get_untracked() else {
                        return view().into_element();
                    };
                    create_form_view(&form_state, file, depth, copy).into_element()
                },
            )
            .into_element()
        }))
    }
}

fn create_form_view(
    state: &Rc<FilesBinding>,
    file: crate::create::Naming,
    depth: usize,
    copy: FileCopy,
) -> impl IntoElement {
    use crate::view::files::form::{CreateForm, FormActions, NameFields, create_form};
    file.mount();
    let token = file.token.clone();
    let current_state = state.clone();
    let confirm_state = state.clone();
    let dismiss_state = state.clone();
    create_form(
        CreateForm {
            name: NameFields {
                value: file.value,
                composing: file.composing,
            },
            kind: file.kind(),
            editable: file.editable(),
            status: Rc::new(move || file.status(copy)),
            actions: FormActions {
                current: Rc::new(move || (current_state.create.is_current)(&token)),
                confirm: Rc::new(move || {
                    (confirm_state.create.submit)(
                        confirm_state.create_composing(),
                        &|service, target| confirm_state.create_target_current(service, target),
                    );
                }),
                dismiss: Rc::new(move || {
                    (dismiss_state.create.dismiss)(&|service, target| {
                        dismiss_state.create_target_current(service, target)
                            && !dismiss_state.create_composing()
                    });
                }),
            },
        },
        depth,
        copy,
    )
}

pub(super) fn start_create(
    state: &Rc<FilesBinding>,
    target: CreateTarget,
    trigger: ElementRef,
    blocked: bool,
) -> Result<(), octarium_i18n::message::UiText> {
    let observation = state.create_observation();
    let Some(service) = observation.service.clone() else {
        return Err(octarium_i18n::message::UiText::verbatim(
            "The workspace service is unavailable",
        ));
    };
    let capture = FileCreateCapture {
        scope: target.scope.clone(),
        service: service.clone(),
    };
    let admitted = (state.create.admit)(crate::create::window::Start {
        scope: target.scope.clone(),
        service,
        target,
        blocked,
        connection_available: state.backend.is_some(),
        observation,
    })
    .map_err(|error| octarium_i18n::message::UiText::verbatim(error.to_string()))?;
    (state.create.start)(admitted, Rc::new(move || trigger.focus()), &mut |parent| {
        state.prepare_file_directory(capture.clone(), parent)
    })
    .map_err(|error| octarium_i18n::message::UiText::verbatim(error.to_string()))
}

pub(super) fn shared_state(slot: &SharedState) -> Rc<FilesBinding> {
    slot.get_or_init(|| FilesBinding::new(None)).clone()
}

impl FilesPlugin {
    pub fn register_worker<O, H>(&self, registry: &mut WorkerRegistry, host: H)
    where
        O: FilesWorkspaceOwner,
        H: DraftPersistenceHost<O>,
    {
        let worker = FilesWorker::<O, H> {
            state: self.state.clone(),
            host,
            owner: PhantomData,
        };
        assert!(!registry.register("octarium.files", worker));
    }
}

struct FilesWorker<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> {
    state: SharedState,
    host: H,
    owner: PhantomData<O>,
}

impl<O: FilesWorkspaceOwner, H: DraftPersistenceHost<O>> Worker for FilesWorker<O, H> {
    fn start(self: Box<Self>, cx: WorkerCx) -> Box<dyn WorkerHandle> {
        let env = cx
            .environment::<RuntimeEnv>()
            .expect("files worker needs RuntimeEnv");
        let updates = cx
            .services
            .service::<SurfaceUpdates>()
            .expect("surface publication readers");
        let (handle, feature) = crate::plugin::build::<O, H>(env, self.host);
        if let Some(preferences) = cx.services.service::<super::FileTreePreferencesService>() {
            handle.install_preferences(preferences.0.clone());
        }
        let state = FilesBinding::new(Some(Rc::new(handle)));
        assert!(
            self.state.set(state.clone()).is_ok(),
            "start workers before restoring panels"
        );
        updates.register(move |scope| state.poll(scope));
        HandedOffWorker::<Box<dyn WorkerPlugin>>::boxed(Box::new(feature))
    }
}
