//! Window-owned rename and delete custody for captured workspace file-tree entries.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::message::UiText;
use octarium_ui_files::{
    FilesTreePath, TreeProjectionKey, TreeProjectionKind,
    browser::FilesScope,
    mutate::{CaptureError, MutationTarget},
    view::files::{ResourceError, ResourceMutators, ResourceTarget},
};

use super::super::*;

#[derive(Clone)]
pub(crate) enum FileMutation {
    Rename {
        token: Rc<()>,
        target: MutationTarget,
        tab_guard: Option<Rc<dyn Fn() -> bool>>,
        value: Signal<String>,
        composing: Signal<bool>,
        pending: Signal<bool>,
        error: Signal<Option<String>>,
        restore_focus: Rc<dyn Fn()>,
    },
    Delete {
        token: Rc<()>,
        target: MutationTarget,
        pending: Signal<bool>,
        error: Signal<Option<String>>,
        restore_focus: Rc<dyn Fn()>,
    },
}

impl FileMutation {
    pub(crate) fn token(&self) -> &Rc<()> {
        match self {
            Self::Rename { token, .. } | Self::Delete { token, .. } => token,
        }
    }

    fn is_pending(&self) -> bool {
        match self {
            Self::Rename { pending, .. } | Self::Delete { pending, .. } => pending.get_untracked(),
        }
    }
}

/// Bounded window-owned state: a transient context menu must never own the form's signals.
#[derive(Clone, Copy)]
pub(in crate::nsh::window) struct Fields(octarium_ui_files::view::files::form::MutationFields);

impl Fields {
    pub(in crate::nsh::window) fn new() -> Self {
        Self(Default::default())
    }

    fn open_rename(self, target: MutationTarget, trigger: ElementRef) -> FileMutation {
        self.0.reset(target.entry_name.clone());
        FileMutation::Rename {
            token: Rc::new(()),
            target,
            tab_guard: None,
            value: self.0.name.value,
            composing: self.0.name.composing,
            pending: self.0.pending,
            error: self.0.error,
            restore_focus: Rc::new(move || trigger.focus()),
        }
    }

    fn open_delete(self, target: MutationTarget, trigger: ElementRef) -> FileMutation {
        self.0.reset(String::new());
        FileMutation::Delete {
            token: Rc::new(()),
            target,
            pending: self.0.pending,
            error: self.0.error,
            restore_focus: Rc::new(move || trigger.focus()),
        }
    }
}

impl ViewState {
    pub(crate) fn file_mutation_visible(&self) -> bool {
        self.file_mutation.with(Option::is_some)
    }

    pub(crate) fn files_mutate_callbacks(&self) -> ResourceMutators {
        let renaming = self.clone();
        let deleting = self.clone();
        ResourceMutators {
            rename: Rc::new(move |target, trigger| renaming.begin_file_rename(target, trigger)),
            delete: Rc::new(move |target, trigger| deleting.begin_file_delete(target, trigger)),
        }
    }

    pub(crate) fn file_mutation_is_current(&self, token: &Rc<()>) -> bool {
        self.file_mutation
            .with_untracked(|m| m.as_ref().is_some_and(|m| Rc::ptr_eq(m.token(), token)))
    }

    pub(crate) fn begin_file_rename(
        &self,
        target: ResourceTarget,
        trigger: ElementRef,
    ) -> Result<(), UiText> {
        let target = self.admit_tree_mutation(&target)?;
        batch(|| {
            self.dismiss_file_name();
            let next = self.file_mutation_fields.open_rename(target, trigger);
            self.file_mutation.set(Some(next));
        });
        Ok(())
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: FilesScope,
        file: WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), UiText> {
        let stale = || octarium_ui_files::view::files::ResourceError::Stale.message();
        if !guard() {
            return Err(stale());
        }
        let path = FilesTreePath::Entry(file);
        let target = ResourceTarget {
            scope,
            key: TreeProjectionKey::Node(path.clone()),
            path,
            kind: TreeProjectionKind::File,
            is_symlink: false,
        };
        let target = self.admit_tree_mutation(&target)?;
        batch(|| {
            self.dismiss_file_name();
            let mut form = self.file_mutation_fields.open_rename(target, trigger);
            if let FileMutation::Rename { tab_guard, .. } = &mut form {
                *tab_guard = Some(guard);
            }
            self.file_mutation.set(Some(form));
        });
        Ok(())
    }

    pub(crate) fn begin_file_delete(
        &self,
        target: ResourceTarget,
        trigger: ElementRef,
    ) -> Result<(), UiText> {
        let target = self.admit_tree_mutation(&target)?;
        batch(|| {
            self.dismiss_file_name();
            let next = self.file_mutation_fields.open_delete(target, trigger);
            self.file_mutation.set(Some(next));
        });
        Ok(())
    }

    fn admit_tree_mutation(&self, target: &ResourceTarget) -> Result<MutationTarget, UiText> {
        if self.navigation_blocked() {
            return Err(octarium_ui_files::view::files::ResourceError::FinishComposing.message());
        }
        if self
            .file_mutation
            .with_untracked(|m| m.as_ref().is_some_and(FileMutation::is_pending))
        {
            return Err(octarium_ui_files::view::files::ResourceError::Stale.message());
        }
        if !self.file_mutation_scope_current(&target.scope) {
            return Err(ResourceError::Stale.message());
        }
        MutationTarget::capture(
            target.scope.clone(),
            target.key.clone(),
            &target.path,
            target.kind == TreeProjectionKind::Directory,
        )
        .map_err(|error| match error {
            CaptureError::Stale => ResourceError::Stale.message(),
            CaptureError::PathEncoding => ResourceError::PathEncoding.message(),
        })
    }

    fn file_mutation_scope_current(&self, scope: &FilesScope) -> bool {
        self.model.with_untracked(|model| {
            model.connected
                && model.request == scope.request
                && model.selected.as_ref() == Some(&scope.workspace)
                && model.files.scope.as_ref() == Some(scope)
        })
    }

    pub(crate) fn dismiss_file_mutation(&self) {
        let Some(current) = self.file_mutation.with_untracked(|m| m.clone()) else {
            return;
        };
        match &current {
            FileMutation::Rename {
                composing,
                pending,
                restore_focus,
                ..
            } => {
                if composing.get_untracked() || pending.get_untracked() {
                    return;
                }
                self.file_mutation.set(None);
                restore_focus();
            }
            FileMutation::Delete {
                pending,
                restore_focus,
                ..
            } => {
                if pending.get_untracked() {
                    return;
                }
                self.file_mutation.set(None);
                restore_focus();
            }
        }
    }

    pub(crate) fn confirm_file_rename(&self, original: &Rc<()>) {
        use octarium_ui_files::view::files::{file_entry_name, validate_entry_rename};

        let Some(mutation @ FileMutation::Rename { .. }) = self.file_mutation.get_untracked()
        else {
            return;
        };
        let FileMutation::Rename {
            token,
            target,
            tab_guard,
            value,
            error,
            ..
        } = &mutation
        else {
            return;
        };
        if !Rc::ptr_eq(original, token) || !self.file_mutation_fields.0.available() {
            return;
        }
        if !self.file_mutation_scope_current(&target.scope) {
            error.set(Some("The original file scope is no longer current".into()));
            return;
        }
        let new_name = value.get_untracked();
        if let Some(guard) = tab_guard
            && !guard()
        {
            error.set(Some("The original file tab is no longer current".into()));
            return;
        }
        let guarded_name = tab_guard.as_ref().map(|_| file_entry_name(&target.file));
        let current_name = guarded_name.as_deref().unwrap_or(&target.entry_name);
        if validate_entry_rename(current_name, &new_name).is_ok() {
            self.submit_file_rename(mutation, new_name);
        }
    }

    fn submit_file_rename(&self, mutation: FileMutation, new_name: String) {
        if !self.owner.is_live() {
            return;
        }
        let FileMutation::Rename {
            token,
            target,
            error,
            restore_focus,
            ..
        } = mutation
        else {
            return;
        };
        let Some(connection) = self.connection.clone() else {
            error.set(Some("Files connection unavailable".into()));
            return;
        };
        if !self.file_mutation_fields.0.begin() {
            return;
        }
        let state = self.clone();
        self.owner.run(|| {
            spawn(async move {
                let result = connection
                    .rename_workspace_entry(&target.scope.workspace, &target.file, &new_name)
                    .await;
                state.finish_tree_mutation(token, target, restore_focus, result.map(|_| ()));
            })
        });
    }

    pub(crate) fn confirm_file_delete(&self, original: &Rc<()>) {
        if !self.owner.is_live() {
            return;
        }
        let Some(FileMutation::Delete {
            token,
            target,
            pending,
            error,
            restore_focus,
            ..
        }) = self.file_mutation.with_untracked(|m| m.clone())
        else {
            return;
        };
        if !Rc::ptr_eq(original, &token) || pending.get_untracked() {
            return;
        }
        if !self.file_mutation_scope_current(&target.scope) {
            error.set(Some("The original file scope is no longer current".into()));
            return;
        }
        let Some(connection) = self.connection.clone() else {
            error.set(Some("Files connection unavailable".into()));
            return;
        };
        if !self.file_mutation_fields.0.begin() {
            return;
        }
        let state = self.clone();
        self.owner.run(|| {
            spawn(async move {
                let result = connection
                    .delete_workspace_entry(&target.scope.workspace, &target.file)
                    .await;
                state.finish_tree_mutation(token, target, restore_focus, result);
            })
        });
    }

    fn finish_tree_mutation(
        &self,
        token: Rc<()>,
        target: MutationTarget,
        restore_focus: Rc<dyn Fn()>,
        result: Result<(), octarium_domain::files::FileOperationError>,
    ) {
        let current = self
            .file_mutation
            .try_get()
            .flatten()
            .map(|form| form.token().clone());
        let dismiss = self.file_mutation_fields.0.finish(
            current.as_ref(),
            &token,
            result.as_ref().err().map(ToString::to_string),
        );
        if dismiss && self.file_mutation_is_current(&token) {
            let _ = self.file_mutation.try_set(None);
            restore_focus();
        }
        if result.is_ok()
            && let Some(connection) = &self.connection
        {
            let _ = connection.files(target.refresh_parent());
            if let Some(editor) = connection.editor(&target.scope.workspace) {
                for intent in target.check_open_documents(editor.view().documents) {
                    let _ = editor.submit(intent);
                }
            }
        }
    }
}
