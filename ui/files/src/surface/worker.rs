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
use octarium_domain::{files::FileOperationError, workspace::WorkspaceFileId};
use octarium_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use octarium_ui_surface::plugin::{
    GuardKind, GuardSnapshot, HandedOffWorker, TabInlineEditor, Worker, WorkerCx, WorkerHandle,
    WorkerRegistry,
};

use crate::{
    browser::{FilesIntent, FilesScope, FilesView},
    create::{
        coordinator::RootTicket,
        window::{Observation, Registration, Tick},
    },
    editor::Editor,
    mutate::{MutationTarget, TreeMutation},
    plugin::{FilesHandle, FilesPublications},
    runtime::{DraftPersistenceHost, FileCreateCapture, FilesWorkspaceOwner},
    view::files::{
        CreateTarget, FileCopy, InlineRename, ResourceMutators,
        form::{
            DeleteForm, FileMutation, FormActions, MutationConfirmation, MutationFields,
            MutationObservation, MutationRegistration, MutationStart, NameFields, RenameForm,
            RenameSurface, delete_form, register_mutations, rename_form,
        },
    },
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
    fn mutate(
        &self,
        target: MutationTarget,
        service: ServiceId,
        mutation: TreeMutation,
    ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError>;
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

    fn mutate(
        &self,
        target: MutationTarget,
        service: ServiceId,
        mutation: TreeMutation,
    ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError> {
        FilesHandle::mutate(self, target, service, mutation)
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
    pub mutations: MutationRegistration,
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
            mutations: register_mutations(Owner::current()),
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
                self.mutations.clear_idle();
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

    pub(super) fn mutation_observation(&self) -> MutationObservation {
        let scope = self.scope.get_untracked();
        MutationObservation {
            connected: scope.service.is_some(),
            request: scope.request,
            workspace: scope.workspace,
            scope: self.view.with_untracked(|view| view.scope.clone()),
        }
    }

    fn dismiss_create(&self) {
        (self.create.dismiss)(&|_, _| false);
    }

    pub(super) fn open_mutation(
        &self,
        action: MutationStart,
        trigger: ElementRef,
        blocked: bool,
    ) -> Result<(), octarium_i18n::message::UiText> {
        self.mutations.open(
            action,
            || blocked,
            || self.mutation_observation(),
            || self.dismiss_create(),
            Rc::new(move || trigger.focus()),
        )
    }

    pub(super) fn confirm_mutation(&self, kind: MutationConfirmation, token: &Rc<()>) {
        self.mutations.confirm(
            kind,
            token,
            || self.mutation_observation(),
            |target, operation| {
                let Some(backend) = &self.backend else {
                    return Err(FileOperationError::WriteFailed(
                        "Files worker unavailable".into(),
                    ));
                };
                let Some(service) = self.scope.get_untracked().service else {
                    return Err(FileOperationError::Denied);
                };
                backend.mutate(target, service, operation)
            },
        );
    }

    pub(super) fn resource_mutators(
        self: &Rc<Self>,
        guards: Memo<GuardSnapshot>,
    ) -> ResourceMutators {
        let blocked = move || {
            guards.with_untracked(|g| {
                g.is_active(GuardKind::ImeComposition)
                    || g.is_active(GuardKind::NavigationBlock)
                    || g.is_active(GuardKind::ModalConfirm)
            })
        };
        let rename_state = self.clone();
        let delete_state = self.clone();
        ResourceMutators {
            rename: Rc::new(move |target, trigger| {
                rename_state.open_mutation(MutationStart::RenameTree(target), trigger, blocked())
            }),
            delete: Rc::new(move |target, trigger| {
                delete_state.open_mutation(MutationStart::Delete(target), trigger, blocked())
            }),
        }
    }

    pub(super) fn inline_rename(self: &Rc<Self>, copy: FileCopy) -> InlineRename {
        let active_signal = self.mutations.active();
        let active = Rc::new(move |scope: &FilesScope, key: &crate::TreeProjectionKey| {
            active_signal.with(|mutation| {
                matches!(
                    mutation.as_ref(),
                    Some(FileMutation::Rename {
                        target,
                        tab_guard: None,
                        ..
                    }) if &target.scope == scope && &target.key == key
                )
            })
        });
        let slot_state = self.clone();
        let slot = Rc::new(
            move |scope: FilesScope, key: crate::TreeProjectionKey, depth: usize| {
                let current = slot_state.mutations.active();
                let form_state = slot_state.clone();
                each(
                    move || {
                        current.with(|mutation| match mutation.as_ref() {
                            Some(FileMutation::Rename {
                                token,
                                target,
                                tab_guard: None,
                                ..
                            }) if target.scope == scope && target.key == key => {
                                vec![token.clone()]
                            }
                            _ => Vec::new(),
                        })
                    },
                    Rc::as_ptr,
                    move |_, _| {
                        let Some(mutation) = current.get_untracked() else {
                            return view().into_element();
                        };
                        form_state.rename_form_view(mutation, RenameSurface::Tree(depth), copy)
                    },
                )
                .into_element()
            },
        );
        InlineRename { active, slot }
    }

    pub(super) fn tab_inline_rename(
        self: &Rc<Self>,
        workspace: WorkspaceKey,
        file: octarium_domain::workspace::WorkspaceFileId,
        copy: FileCopy,
    ) -> TabInlineEditor {
        let active_signal = self.mutations.active();
        let active_workspace = workspace.clone();
        let active_file = file.clone();
        let active = computed(move || {
            active_signal.with(|mutation| match mutation.as_ref() {
                Some(FileMutation::Rename {
                    token,
                    target,
                    tab_guard: Some(_),
                    ..
                }) if target.scope.workspace == active_workspace && target.file == active_file => {
                    Some(token.clone())
                }
                _ => None,
            })
        });
        let form_state = self.clone();
        let mount: Rc<dyn Fn() -> AnyElement> = Rc::new(move || {
            let Some(mutation) = active_signal.get_untracked() else {
                return view().into_element();
            };
            let FileMutation::Rename {
                ref target,
                tab_guard: Some(_),
                ..
            } = mutation
            else {
                return view().into_element();
            };
            if target.scope.workspace != workspace || target.file != file {
                return view().into_element();
            }
            form_state.rename_form_view(mutation, RenameSurface::Tab, copy)
        });
        TabInlineEditor { active, mount }
    }

    pub(super) fn mutation_dialogs(self: &Rc<Self>, copy: FileCopy) -> AnyElement {
        let current = self.mutations.active();
        let state = self.clone();
        each(
            move || {
                current.with(|mutation| match mutation.as_ref() {
                    Some(FileMutation::Delete { token, .. }) => vec![token.clone()],
                    _ => Vec::new(),
                })
            },
            Rc::as_ptr,
            move |_, _| {
                let mutation = current.get_untracked();
                let Some(FileMutation::Delete {
                    token,
                    target,
                    pending,
                    error,
                    ..
                }) = mutation
                else {
                    return view().into_element();
                };
                let guard_state = state.clone();
                let confirm_state = state.clone();
                let dismiss_state = state.clone();
                let confirm_token = token.clone();
                delete_form(
                    DeleteForm {
                        entry_name: target.entry_name,
                        is_directory: target.is_directory,
                        pending,
                        error,
                        actions: FormActions {
                            current: Rc::new(move || guard_state.mutations.is_current(&token)),
                            confirm: Rc::new(move || {
                                confirm_state
                                    .confirm_mutation(MutationConfirmation::Delete, &confirm_token);
                            }),
                            dismiss: Rc::new(move || dismiss_state.mutations.dismiss()),
                        },
                    },
                    copy,
                )
            },
        )
        .into_element()
    }

    fn rename_form_view(
        self: &Rc<Self>,
        mutation: FileMutation,
        surface: RenameSurface,
        copy: FileCopy,
    ) -> AnyElement {
        let FileMutation::Rename {
            token,
            target,
            value,
            composing,
            pending,
            error,
            ..
        } = mutation
        else {
            return view().into_element();
        };
        let current_token = token.clone();
        let guard_state = self.clone();
        let confirm_state = self.clone();
        let dismiss_state = self.clone();
        rename_form(
            RenameForm {
                fields: MutationFields {
                    name: NameFields { value, composing },
                    pending,
                    error,
                },
                current_name: target.entry_name,
                is_directory: target.is_directory,
                actions: FormActions {
                    current: Rc::new(move || guard_state.mutations.is_current(&current_token)),
                    confirm: Rc::new(move || {
                        confirm_state.confirm_mutation(MutationConfirmation::Rename, &token);
                    }),
                    dismiss: Rc::new(move || dismiss_state.mutations.dismiss()),
                },
            },
            surface,
            copy,
        )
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
    let observed = file.clone();
    let feedback = use_context::<crate::view::FilesFeedback>();
    let last = RefCell::new(None);
    effect(move || {
        let next = observed.feedback(copy);
        if *last.borrow() != next {
            if let (Some(feedback), Some((message, level))) = (&feedback, &next) {
                (feedback.0)(message.clone(), *level);
            }
            *last.borrow_mut() = next;
        }
    });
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
