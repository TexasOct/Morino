//! Reactive form state. Allocate once under the window, not under a popup.
use nsh_core::prelude::*;
use tokio::task::JoinHandle;

#[derive(Clone, Copy)]
pub struct NameFields {
    pub value: Signal<String>,
    pub composing: Signal<bool>,
}

impl Default for NameFields {
    fn default() -> Self {
        Self {
            value: signal(String::new()),
            composing: signal(false),
        }
    }
}

impl NameFields {
    pub fn reset(self, value: String) {
        self.value.set(value);
        self.composing.set(false);
    }
}

#[derive(Clone, Copy)]
pub struct MutationFields {
    pub name: NameFields,
    pub pending: Signal<bool>,
    pub error: Signal<Option<String>>,
}

use morino_api::WorkspaceKey;
use morino_domain::{files::FileOperationError, workspace::WorkspaceFileId};

use super::{
    FileCreateKind, RenameDraft, RenameStatus, ResourceError, ResourceTarget, create_copy,
    delete_copy, rename_caret_end,
};
use crate::{
    FilesTreePath, TreeProjectionKey, TreeProjectionKind,
    browser::FilesScope,
    mutate::{MutationTarget, TreeMutation},
    view::FileCopy,
};

struct PendingMutation {
    pub token: Rc<()>,
    pub target: MutationTarget,
    pub restore_focus: Rc<dyn Fn()>,
    pub operation: TreeMutation,
}

type MutationResult = Result<(), FileOperationError>;
type StartedMutation = Result<JoinHandle<MutationResult>, FileOperationError>;

pub struct MutationObservation {
    pub connected: bool,
    pub request: u64,
    pub workspace: Option<WorkspaceKey>,
    pub scope: Option<FilesScope>,
}

impl MutationObservation {
    fn contains(&self, scope: &FilesScope) -> bool {
        self.connected
            && self.request == scope.request
            && self.workspace.as_ref() == Some(&scope.workspace)
            && self.scope.as_ref() == Some(scope)
    }
}

pub enum MutationStart {
    RenameTree(ResourceTarget),
    RenameTab {
        scope: FilesScope,
        file: WorkspaceFileId,
        guard: Rc<dyn Fn() -> bool>,
    },
    Delete(ResourceTarget),
}

#[derive(Clone, Copy)]
pub enum MutationConfirmation {
    Rename,
    Delete,
}

#[derive(Clone, Copy)]
pub struct MutationRegistration {
    owner: Owner,
    active: Signal<Option<FileMutation>>,
    fields: MutationFields,
}

pub fn register_mutations(owner: Owner) -> MutationRegistration {
    MutationRegistration {
        owner,
        active: signal_with(None, SignalEquals::Never),
        fields: MutationFields::default(),
    }
}

impl MutationRegistration {
    pub fn active(self) -> ReadSignal<Option<FileMutation>> {
        self.active.read_only()
    }

    pub fn is_current(self, token: &Rc<()>) -> bool {
        self.active.with_untracked(|form| {
            form.as_ref()
                .is_some_and(|form| Rc::ptr_eq(form.token(), token))
        })
    }

    pub fn open(
        self,
        action: MutationStart,
        blocked: impl FnOnce() -> bool,
        observe: impl FnOnce() -> MutationObservation,
        dismiss_creation: impl FnOnce(),
        restore_focus: Rc<dyn Fn()>,
    ) -> Result<(), UiText> {
        let (target, guard, delete) = match action {
            MutationStart::RenameTree(target) => (target, None, false),
            MutationStart::RenameTab { scope, file, guard } => {
                if !guard() {
                    return Err(ResourceError::Stale.message());
                }
                let path = FilesTreePath::Entry(file);
                let target = ResourceTarget {
                    scope,
                    key: TreeProjectionKey::Node(path.clone()),
                    path,
                    kind: TreeProjectionKind::File,
                    is_symlink: false,
                };
                (target, Some(guard), false)
            }
            MutationStart::Delete(target) => (target, None, true),
        };
        if blocked() {
            return Err(ResourceError::FinishComposing.message());
        }
        if self
            .active
            .with_untracked(|form| form.as_ref().is_some_and(FileMutation::is_pending))
            || !observe().contains(&target.scope)
        {
            return Err(ResourceError::Stale.message());
        }
        let target = target.mutation_target()?;
        batch(|| {
            dismiss_creation();
            let form = if delete {
                self.fields.open_delete(target, restore_focus)
            } else {
                self.fields.open_rename(target, guard, restore_focus)
            };
            self.active.set(Some(form));
        });
        Ok(())
    }

    pub fn dismiss(self) {
        if let Some(form) = self.active.get_untracked()
            && let Some(restore_focus) = form.dismissal()
        {
            untracked(|| self.active.set(None));
            restore_focus();
        }
    }

    pub fn clear_idle(self) {
        if let Some(form) = self.active.get_untracked()
            && form.dismissal().is_some()
        {
            untracked(|| self.active.set(None));
        }
    }

    pub fn confirm(
        self,
        kind: MutationConfirmation,
        token: &Rc<()>,
        observe: impl FnOnce() -> MutationObservation,
        start: impl FnOnce(MutationTarget, TreeMutation) -> StartedMutation,
    ) {
        if !self.owner.is_live() {
            return;
        }
        let Some(form) = self.active.get_untracked() else {
            return;
        };
        let current = |scope: &FilesScope| observe().contains(scope);
        let pending = match kind {
            MutationConfirmation::Rename => form.confirm_rename(token, self.fields, current),
            MutationConfirmation::Delete => form.confirm_delete(token, self.fields, current),
        };
        if let Some(pending) = pending {
            self.submit(pending, start);
        }
    }

    fn submit(
        self,
        pending: PendingMutation,
        start: impl FnOnce(MutationTarget, TreeMutation) -> StartedMutation,
    ) {
        let PendingMutation {
            token,
            target,
            restore_focus,
            operation,
        } = pending;
        let completion = match start(target, operation) {
            Ok(completion) => completion,
            Err(error) => {
                self.finish(token, restore_focus, Err(error));
                return;
            }
        };
        self.owner.run(|| {
            spawn(async move {
                let result = completion.await.unwrap_or_else(|error| {
                    Err(FileOperationError::WriteFailed(error.to_string()))
                });
                self.finish(token, restore_focus, result);
            });
        });
    }

    fn finish(self, token: Rc<()>, restore_focus: Rc<dyn Fn()>, result: MutationResult) {
        let current = self
            .active
            .try_get()
            .flatten()
            .map(|form| form.token().clone());
        let dismiss = self.fields.finish(
            current.as_ref(),
            &token,
            result.as_ref().err().map(ToString::to_string),
        );
        if dismiss && self.is_current(&token) {
            let _ = self.active.try_set(None);
            restore_focus();
        }
    }
}

#[derive(Clone)]
pub enum FileMutation {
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
    pub fn token(&self) -> &Rc<()> {
        match self {
            Self::Rename { token, .. } | Self::Delete { token, .. } => token,
        }
    }

    pub fn is_pending(&self) -> bool {
        match self {
            Self::Rename { pending, .. } | Self::Delete { pending, .. } => pending.get_untracked(),
        }
    }

    pub fn dismissal(&self) -> Option<&dyn Fn()> {
        if self.is_pending() {
            return None;
        }
        match self {
            Self::Rename { composing, .. } if composing.get_untracked() => None,
            Self::Rename { restore_focus, .. } | Self::Delete { restore_focus, .. } => {
                Some(restore_focus.as_ref())
            }
        }
    }
    fn confirm_rename(
        self,
        original: &Rc<()>,
        fields: MutationFields,
        scope_current: impl FnOnce(&FilesScope) -> bool,
    ) -> Option<PendingMutation> {
        use super::{file_entry_name, validate_entry_rename};

        let Self::Rename {
            token,
            target,
            tab_guard,
            value,
            error,
            restore_focus,
            ..
        } = self
        else {
            return None;
        };
        if !Rc::ptr_eq(original, &token) || !fields.available() {
            return None;
        }
        if !scope_current(&target.scope) {
            error.set(Some("The original file scope is no longer current".into()));
            return None;
        }
        let new_name = value.get_untracked();
        if tab_guard.as_ref().is_some_and(|guard| !guard()) {
            error.set(Some("The original file tab is no longer current".into()));
            return None;
        }
        let guarded_name = tab_guard.as_ref().map(|_| file_entry_name(&target.file));
        let current_name = guarded_name.as_deref().unwrap_or(&target.entry_name);
        validate_entry_rename(current_name, &new_name).ok()?;
        fields.begin().then_some(PendingMutation {
            token,
            target,
            restore_focus,
            operation: TreeMutation::Rename(new_name),
        })
    }

    fn confirm_delete(
        self,
        original: &Rc<()>,
        fields: MutationFields,
        scope_current: impl FnOnce(&FilesScope) -> bool,
    ) -> Option<PendingMutation> {
        let Self::Delete {
            token,
            target,
            pending,
            error,
            restore_focus,
        } = self
        else {
            return None;
        };
        if !Rc::ptr_eq(original, &token) || pending.get_untracked() {
            return None;
        }
        if !scope_current(&target.scope) {
            error.set(Some("The original file scope is no longer current".into()));
            return None;
        }
        fields.begin().then_some(PendingMutation {
            token,
            target,
            restore_focus,
            operation: TreeMutation::Delete,
        })
    }
}

impl MutationFields {
    pub fn open_rename(
        self,
        target: MutationTarget,
        tab_guard: Option<Rc<dyn Fn() -> bool>>,
        restore_focus: Rc<dyn Fn()>,
    ) -> FileMutation {
        self.reset(target.entry_name.clone());
        FileMutation::Rename {
            token: Rc::new(()),
            target,
            tab_guard,
            value: self.name.value,
            composing: self.name.composing,
            pending: self.pending,
            error: self.error,
            restore_focus,
        }
    }

    pub fn open_delete(self, target: MutationTarget, restore_focus: Rc<dyn Fn()>) -> FileMutation {
        self.reset(String::new());
        FileMutation::Delete {
            token: Rc::new(()),
            target,
            pending: self.pending,
            error: self.error,
            restore_focus,
        }
    }
}

impl Default for MutationFields {
    fn default() -> Self {
        Self {
            name: NameFields::default(),
            pending: signal(false),
            error: signal(None),
        }
    }
}

impl MutationFields {
    pub fn reset(self, name: String) {
        self.name.reset(name);
        self.pending.set(false);
        self.error.set(None);
    }

    pub fn available(self) -> bool {
        !self.name.composing.get_untracked() && !self.pending.get_untracked()
    }

    pub fn begin(self) -> bool {
        if !self.available() {
            return false;
        }
        self.pending.set(true);
        self.error.set(None);
        true
    }

    /// Settle only the presentation that started the operation. The host may
    /// still apply workspace effects for an operation whose form has gone away.
    pub fn finish(
        self,
        current: Option<&Rc<()>>,
        submitted: &Rc<()>,
        error: Option<String>,
    ) -> bool {
        if !current.is_some_and(|token| Rc::ptr_eq(token, submitted)) {
            return false;
        }
        let succeeded = error.is_none();
        let _ = self.pending.try_set(false);
        if !succeeded {
            let _ = self.error.try_set(error);
        }
        succeeded
    }
}

/// Presentation state for a create form. A host grants or withdraws permission
/// and supplies progress; the form never owns the operation or its receipt.
#[derive(Clone, Copy)]
pub struct CreateFields {
    pub name: NameFields,
    pub visible: Signal<bool>,
    pub confirming: Signal<bool>,
}

impl Default for CreateFields {
    fn default() -> Self {
        Self {
            name: NameFields::default(),
            visible: signal(false),
            confirming: signal(false),
        }
    }
}

impl CreateFields {
    pub fn reset(self) {
        self.name.reset(String::new());
        self.visible.set(true);
        self.confirming.set(false);
    }

    pub fn confirmable(self, editable: bool) -> bool {
        self.visible.get_untracked()
            && crate::view::new_file::can_confirm(
                editable,
                self.name.composing.get_untracked(),
                &self.name.value.get_untracked(),
            )
    }

    pub fn hide(self) -> bool {
        if !self.visible.get_untracked() || self.name.composing.get_untracked() {
            return false;
        }
        self.visible.set(false);
        true
    }

    pub fn invalidate(self) {
        if !self.name.composing.get_untracked() {
            self.visible.set(false);
        }
    }

    /// Consume a queued Enter exactly once at the ready/finished boundary.
    pub fn advance(self, became_ready: bool, clear_confirming: bool) -> bool {
        let queued = self.confirming.get_untracked();
        if clear_confirming {
            self.confirming.set(false);
        }
        self.visible.get_untracked() && queued && became_ready
    }
}

use std::rc::Rc;

use morino_plugin_sdk::i18n::message::{MessageId, UiText, UiValue};
use morino_ui_kit::style::ColorRole;
use morino_ui_surface::frame::{InlineNamingOptions, NamingForm, inline_naming, tab_inline_naming};

pub struct FormActions {
    pub current: Rc<dyn Fn() -> bool>,
    pub confirm: Rc<dyn Fn()>,
    pub dismiss: Rc<dyn Fn()>,
}

pub struct CreateForm {
    pub name: NameFields,
    pub kind: FileCreateKind,
    pub editable: Memo<bool>,
    pub status: Rc<dyn Fn() -> (String, ColorRole)>,
    pub actions: FormActions,
}

pub struct RenameForm {
    pub fields: MutationFields,
    pub current_name: String,
    pub is_directory: bool,
    pub actions: FormActions,
}

pub fn create_form(form: CreateForm, depth: usize, copy: FileCopy) -> impl IntoElement {
    let CreateForm {
        name: NameFields { value, composing },
        kind,
        editable,
        status,
        actions,
    } = form;
    let directory = kind == FileCreateKind::Directory;
    let tr = move |id: morino_plugin_sdk::i18n::message::MessageRef| {
        copy.with(|i| i.borrow_mut().tr_ref(id, &[]))
    };
    let create_copy = create_copy(kind);
    inline_naming(
        NamingForm {
            value,
            composing,
            title: Rc::new(move || tr(create_copy.title.into())),
            confirm_label: Rc::new(move || tr(crate::i18n::FilesMessage::FileCreateConfirm.into())),
            dismiss_label: Rc::new(move || tr(MessageId::NoticeDismiss.into())),
            check_label: Rc::new(
                move || tr(crate::i18n::FilesMessage::NavigatorRenameCheck.into()),
            ),
            editable,
            confirmable: computed(move || {
                crate::view::new_file::can_confirm(editable.get(), composing.get(), &value.get())
            }),
            cancellable: computed(move || !composing.get()),
            check_visible: computed(|| false),
            check_enabled: computed(|| false),
            current: actions.current,
            changed: Rc::new(move |text| value.set(text)),
            confirm: actions.confirm,
            dismiss: actions.dismiss,
            check: Rc::new(|| {}),
            status,
        },
        move || tr(create_copy.placeholder.into()),
        if directory {
            "folder-plus"
        } else {
            "file-plus"
        },
        InlineNamingOptions {
            depth,
            select_end: None,
        },
    )
}

pub fn rename_form(form: RenameForm, surface: RenameSurface, copy: FileCopy) -> AnyElement {
    let RenameForm {
        fields:
            MutationFields {
                name: NameFields { value, composing },
                pending,
                error,
            },
        current_name,
        is_directory,
        actions,
    } = form;
    let tr = move |id: morino_plugin_sdk::i18n::message::MessageRef| {
        copy.with(|i| i.borrow_mut().tr_ref(id, &[]))
    };
    super::super::observe_error_text(move || {
        error.get().map(|reason| {
            UiText::from_ref(crate::i18n::FilesMessage::FileResourceRenameFailed)
                .with_arg("reason", UiValue::Text(reason))
        })
    });
    let unchanged_name = current_name.clone();
    let valid = computed(move || {
        RenameDraft {
            current: &unchanged_name,
            candidate: &value.get(),
        }
        .confirmable()
    });
    let select_end = rename_caret_end(&current_name, is_directory);
    let form = NamingForm {
        value,
        composing,
        title: Rc::new(move || tr(crate::i18n::FilesMessage::FileResourceRename.into())),
        confirm_label: Rc::new(move || tr(MessageId::CommonSave.into())),
        dismiss_label: Rc::new(move || tr(MessageId::NoticeDismiss.into())),
        check_label: Rc::new(move || tr(crate::i18n::FilesMessage::NavigatorRenameCheck.into())),
        editable: computed(move || !pending.get()),
        confirmable: computed(move || !composing.get() && !pending.get() && valid.get()),
        cancellable: computed(move || !composing.get() && !pending.get()),
        check_visible: computed(|| false),
        check_enabled: computed(|| false),
        current: actions.current,
        changed: Rc::new(move |next| {
            batch(|| {
                value.set(next);
                if error.get_untracked().is_some() {
                    error.set(None);
                }
            });
        }),
        confirm: actions.confirm,
        dismiss: actions.dismiss,
        check: Rc::new(|| {}),
        status: Rc::new(move || {
            let draft = RenameDraft {
                current: &current_name,
                candidate: &value.get(),
            };
            match draft.status(pending.get(), error.get().as_deref()) {
                RenameStatus::Pending => (
                    tr(crate::i18n::FilesMessage::FileResourceRenamePending.into()),
                    ColorRole::Muted,
                ),
                RenameStatus::Failed(_) => (String::new(), ColorRole::Muted),
                RenameStatus::Invalid => (
                    tr(crate::i18n::FilesMessage::FileCreateInvalid.into()),
                    ColorRole::Danger,
                ),
                RenameStatus::Idle => (String::new(), ColorRole::Muted),
            }
        }),
    };
    let label = move || tr(MessageId::NavigatorRenameNewName.into());
    match surface {
        RenameSurface::Tree(depth) => inline_naming(
            form,
            label,
            if is_directory { "folder" } else { "file" },
            InlineNamingOptions {
                depth,
                select_end: Some(select_end),
            },
        )
        .into_element(),
        RenameSurface::Tab => tab_inline_naming(form, label, Some(select_end)).into_element(),
    }
}

pub enum RenameSurface {
    Tree(usize),
    Tab,
}

pub struct DeleteForm {
    pub entry_name: String,
    pub is_directory: bool,
    pub pending: Signal<bool>,
    pub error: Signal<Option<String>>,
    pub actions: FormActions,
}

pub fn delete_form(form: DeleteForm, copy: FileCopy) -> AnyElement {
    let DeleteForm {
        entry_name,
        is_directory,
        pending,
        error,
        actions,
    } = form;
    use morino_ui_kit::style;

    let tr = move |id: morino_plugin_sdk::i18n::message::MessageRef| {
        copy.with(|i| i.borrow_mut().tr_ref(id, &[]))
    };
    super::super::observe_error_text(move || {
        error.get().map(|reason| {
            UiText::from_ref(crate::i18n::FilesMessage::FileResourceDeleteFailed)
                .with_arg("reason", UiValue::Text(reason))
        })
    });
    let delete_copy = delete_copy(is_directory);
    let title_id = delete_copy.title;
    let confirm_id = delete_copy.confirm;
    let escape_current = actions.current.clone();
    let escape_dismiss = actions.dismiss.clone();
    effect(move || {
        if !pending.get() {
            let current = escape_current.clone();
            let dismiss = escape_dismiss.clone();
            on_key_with(
                "escape",
                KeyOptions {
                    when: nsh_core::keymap::When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| {
                    if current() && !pending.get_untracked() {
                        dismiss();
                    }
                },
            );
        }
    });

    let status_line = when(
        move || pending.get(),
        move || {
            text(move || tr(crate::i18n::FilesMessage::FileResourceDeletePending.into()))
                .text_color(style::color(ColorRole::Muted))
        },
    )
    .into_element();

    let close_current = actions.current.clone();
    let close = actions.dismiss;
    let confirm_current = actions.current;
    let confirm = actions.confirm;
    morino_ui_kit::dialog::confirm_dialog(
        55,
        "file-delete-dialog",
        "trash",
        move || tr(title_id.into()),
        {
            let entry_name = entry_name.clone();
            move || {
                copy.with(|i| {
                    i.borrow_mut()
                        .tr_ref(confirm_id, &[("name", UiValue::Text(entry_name.clone()))])
                })
            }
        },
        move || tr(MessageId::CommonCancel.into()),
        move || {
            tr(if pending.get() {
                crate::i18n::FilesMessage::FileResourceDeletePending.into()
            } else {
                crate::i18n::FilesMessage::FileResourceDelete.into()
            })
        },
        Some("file-delete-confirm"),
        move || pending.get(),
        Some(status_line),
        move || {
            if close_current() && !pending.get_untracked() {
                close();
            }
        },
        move || {
            if confirm_current() && !pending.get_untracked() {
                confirm();
            }
        },
    )
    .into_element()
}
