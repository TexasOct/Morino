//! One immutable observation per opening, shared by row and header menus.
use octarium_ui_theme::occlusion::{ExitState, Occlusion, Popup, PopupExit};

use super::*;
use crate::mutate::{CaptureError, MutationTarget};

type CopySignal = ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>;

pub type Rename = Rc<dyn Fn(ResourceTarget, ElementRef) -> Result<(), UiText>>;
pub type Delete = Rc<dyn Fn(ResourceTarget, ElementRef) -> Result<(), UiText>>;

#[derive(Clone)]
pub struct ResourceMutators {
    pub rename: Rename,
    pub delete: Delete,
}

/// Injected resource effects; popup authority remains with each opening.
pub(super) struct Actions {
    pub(super) submit: Submit,
    pub(super) open_file: Open,
    pub(super) create: Create,
    pub(super) mutators: Option<ResourceMutators>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTarget {
    pub scope: FilesScope,
    pub key: crate::TreeProjectionKey,
    pub path: crate::FilesTreePath,
    pub kind: TreeProjectionKind,
    pub is_symlink: bool,
}
impl ResourceTarget {
    pub fn mutation_target(&self) -> Result<MutationTarget, UiText> {
        MutationTarget::capture(
            self.scope.clone(),
            self.key.clone(),
            &self.path,
            self.kind == TreeProjectionKind::Directory,
        )
        .map_err(|error| match error {
            CaptureError::Stale => ResourceError::Stale.message(),
            CaptureError::PathEncoding => ResourceError::PathEncoding.message(),
        })
    }

    pub(super) fn new(scope: FilesScope, item: &TreeProjectionItem) -> Self {
        Self {
            scope,
            key: item.key.clone(),
            path: item.path.clone(),
            kind: item.kind.clone(),
            is_symlink: item.is_symlink,
        }
    }
    pub(super) fn create_target(&self) -> CreateTarget {
        CreateTarget {
            scope: self.scope.clone(),
            key: self.key.clone(),
            path: self.path.clone(),
            kind: self.kind.clone(),
            create_kind: FileCreateKind::File,
        }
    }
    fn matches(&self, item: &TreeProjectionItem) -> bool {
        self.key == item.key
            && self.path == item.path
            && self.kind == item.kind
            && self.is_symlink == item.is_symlink
    }
    fn projected(&self, root: &TreeProjectionItem) -> bool {
        // Root is explicit; its children are displayed even when root.expanded is false.
        if self.matches(root) {
            return true;
        }
        fn visible(target: &ResourceTarget, item: &TreeProjectionItem) -> bool {
            target.matches(item)
                || (item.expanded && item.children.iter().any(|c| visible(target, c)))
        }
        root.children.iter().any(|item| visible(self, item))
    }
    fn present(&self, model: &FilesModel) -> bool {
        model.connected()
            && !model.files_composing()
            && model.request() == self.scope.request
            && model.selected() == Some(&self.scope.workspace)
            && model.files().scope.as_ref() == Some(&self.scope)
            && model.files().cached_tree.is_none()
            && matches!(
                self.kind,
                TreeProjectionKind::File | TreeProjectionKind::Directory
            )
            && model
                .files()
                .tree
                .as_ref()
                .is_some_and(|root| self.projected(root))
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    NewFile,
    NewFolder,
    Open,
    Refresh,
    Absolute,
    Relative,
    Rename,
    Delete,
    Copy,
    Paste,
}
impl Action {
    const ALL: [Self; 10] = [
        Self::NewFile,
        Self::NewFolder,
        Self::Open,
        Self::Refresh,
        Self::Absolute,
        Self::Relative,
        Self::Rename,
        Self::Delete,
        Self::Copy,
        Self::Paste,
    ];
    fn label(self) -> MessageId {
        match self {
            Self::NewFile => MessageId::FileNewFile,
            Self::NewFolder => MessageId::FileNewFolder,
            Self::Open => MessageId::FileResourceOpen,
            Self::Refresh => MessageId::FileResourceRefresh,
            Self::Absolute => MessageId::FileCopyAbsolutePath,
            Self::Relative => MessageId::FileCopyRelativePath,
            Self::Rename => MessageId::FileResourceRename,
            Self::Delete => MessageId::FileResourceDelete,
            Self::Copy => MessageId::FileResourceCopy,
            Self::Paste => MessageId::FileResourcePaste,
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Self::NewFile => "file-plus",
            Self::NewFolder => "folder-plus",
            Self::Open => "file",
            Self::Refresh => "refresh-cw",
            Self::Absolute | Self::Relative | Self::Copy => "copy",
            Self::Rename => "pencil",
            Self::Delete => "trash",
            Self::Paste => "clipboard",
        }
    }
}

fn path_text(
    target: &ResourceTarget,
    action: Action,
    model: &FilesModel,
) -> Result<String, MessageId> {
    let path = match action {
        Action::Absolute => model
            .files()
            .workspace_root
            .as_ref()
            .filter(|root| root.is_absolute())
            .ok_or(MessageId::FileResourceRootUnavailable)?
            .join(target.path.as_relative_path()),
        _ if target.path == crate::FilesTreePath::Root => std::path::PathBuf::from("."),
        _ => target.path.as_relative_path().to_path_buf(),
    };
    path.to_str()
        .map(str::to_owned)
        .ok_or(MessageId::FileResourcePathEncoding)
}
fn reason(
    target: Option<&ResourceTarget>,
    action: Action,
    model: &FilesModel,
    has_mutators: bool,
) -> Option<MessageId> {
    let unavailable = match action {
        Action::Rename if !has_mutators => Some(MessageId::FileResourceRenameUnavailable),
        Action::Delete if !has_mutators => Some(MessageId::FileResourceDeleteUnavailable),
        Action::Copy => Some(MessageId::FileResourceCopyUnavailable),
        Action::Paste => Some(MessageId::FileResourcePasteUnavailable),
        _ => None,
    };
    if unavailable.is_some() {
        return unavailable;
    }
    let Some(target) = target.filter(|target| target.present(model)) else {
        return Some(MessageId::FileResourceStale);
    };
    if matches!(action, Action::Rename | Action::Delete)
        && target.path == crate::FilesTreePath::Root
    {
        return Some(MessageId::FileResourceStale);
    }
    if matches!(action, Action::NewFolder) && !model.files().can_create_directory {
        return Some(MessageId::FileCreateDirectoryUnsupported);
    }
    if matches!(action, Action::Absolute | Action::Relative) {
        return path_text(target, action, model).err();
    }
    None
}

fn invoke(
    target: Option<&ResourceTarget>,
    action: Action,
    model: &FilesModel,
    submit: &Submit,
    open: &Open,
    clipboard: &dyn Fn(String),
) -> Result<(), UiText> {
    if let Some(reason) = reason(target, action, model, false) {
        return Err(UiText::message(reason));
    }
    let target = target.expect("admitted resource target");
    match action {
        Action::Refresh => submit(FilesIntent {
            scope: target.scope.clone(),
            key: target.key.clone(),
            action: FilesAction::Refresh,
        }),
        Action::Open if target.kind == TreeProjectionKind::Directory => submit(FilesIntent {
            scope: target.scope.clone(),
            key: target.key.clone(),
            action: FilesAction::Expand,
        }),
        Action::Open => {
            octarium_domain::workspace::WorkspaceFileId::new(target.path.as_relative_path())
                .map_err(|error| UiText::verbatim(error.to_string()))
                .and_then(|file| open(target.scope.clone(), file))
        }
        Action::Absolute | Action::Relative => {
            clipboard(path_text(target, action, model).map_err(UiText::message)?);
            // NSH's ambient clipboard setter returns (), not an OS acknowledgement.
            Ok(())
        }
        _ => unreachable!("unsupported actions cannot pass policy"),
    }
}

/// Allocated by contents, never by a disposable keyed row or popup inventory.
#[derive(Clone)]
pub(super) struct Menus {
    captured: Signal<Option<ResourceTarget>>,
    open: Signal<bool>,
    armed: Signal<bool>,
    witness: Signal<Option<PopupExit>>,
    popup: Popup,
}
impl Menus {
    pub(super) fn new(model: Prop<FilesModel>) -> Self {
        let menus = Self {
            captured: signal(None),
            open: signal(false),
            armed: signal(false),
            witness: signal(None),
            popup: Popup::new(),
        };
        let revoke = menus.clone();
        watch_opening(model, menus.open, menus.armed, menus.witness, revoke.popup);
        menus
    }
}

/// Open can precede the lazy guard's mount. Wait for that exact opening's
/// witness, then retain its acquisition fence rather than recapturing after a
/// competing overlay has appeared and disappeared in one reactive batch.
fn watch_opening(
    model: Prop<FilesModel>,
    open: Signal<bool>,
    armed: Signal<bool>,
    witness: Signal<Option<PopupExit>>,
    popup: Popup,
) {
    effect(move || {
        if !open.get() {
            return;
        }
        if model.with(|m| !m.connected() || m.files_composing()) {
            open.set(false);
        } else if armed.get() {
            if let Some(original) = witness.get() {
                if original.state() != ExitState::Waiting
                    || popup.exit().as_ref() != Some(&original)
                {
                    open.set(false);
                }
            } else if let Some(original) = popup.exit() {
                witness.set(Some(original));
            } else if popup.obscured() {
                open.set(false);
            }
        }
    });
}

fn inventory(
    model: Prop<FilesModel>,
    target: Option<ResourceTarget>,
    actions: Actions,
    menu: &Menus,
    trigger: ElementRef,
    refused: impl Fn(Result<(), UiText>) + Copy + 'static,
    copy: CopySignal,
) -> Vec<AnyElement> {
    let Actions {
        submit,
        open_file: open,
        create,
        mutators,
    } = actions;
    let popup = &menu.popup;
    let witness = menu.witness;
    let has_mutators = mutators.is_some();
    // Actions without a backing interface are omitted, not shown disabled.
    Action::ALL
        .into_iter()
        .filter(|action| match action {
            Action::Copy | Action::Paste => false,
            Action::Rename | Action::Delete => {
                has_mutators
                    && target
                        .as_ref()
                        .is_some_and(|t| t.path != crate::FilesTreePath::Root)
            }
            Action::Refresh => target
                .as_ref()
                .is_some_and(|t| t.kind == TreeProjectionKind::Directory && !t.is_symlink),
            Action::NewFile | Action::NewFolder => target.as_ref().is_some_and(|t| {
                t.create_target().parent_relative().is_some()
                    && !(t.kind == TreeProjectionKind::Directory && t.is_symlink)
            }),
            _ => true,
        })
        .map(|action| {
            let create = stored(create.clone());
            let mutators = stored(mutators.clone());
            let target = stored(target.clone());
            let popup = stored(popup.clone());
            let submit = stored(submit.clone());
            let open = stored(open.clone());
            let blocked = move || {
                popup.with(|popup| {
                    let current = popup.exit();
                    witness.with(|original| {
                        original.as_ref().is_none_or(|original| {
                            current.as_ref() != Some(original)
                                || original.state() != ExitState::Waiting
                        })
                    })
                })
            };
            let label = move || {
                copy.with(|i18n| {
                    let mut i18n = i18n.borrow_mut();
                    let label = i18n.tr(action.label(), &[]);
                    let reason = model.with(|model| {
                        target.with(|target| reason(target.as_ref(), action, model, has_mutators))
                    });
                    match reason {
                        Some(reason) => format!("{label} · {}", i18n.tr(reason, &[])),
                        None => label,
                    }
                })
            };
            octarium_ui_component::menu::reactive_menu_item(Some(action.icon()), label)
                .disabled(move || {
                    blocked()
                        || model.with(|model| {
                            target.with(|target| {
                                reason(target.as_ref(), action, model, has_mutators).is_some()
                            })
                        })
                })
                .on_select(move || {
                    if blocked() {
                        return;
                    }
                    if matches!(action, Action::NewFile | Action::NewFolder) {
                        let target = target.with(|target| target.clone());
                        if let Some(target) =
                            target.filter(|target| model.with_untracked(|m| target.present(m)))
                        {
                            let mut create_target = target.create_target();
                            if matches!(action, Action::NewFolder) {
                                create_target.create_kind = FileCreateKind::Directory;
                            }
                            refused(create.with(|create| create(create_target, trigger)));
                        }
                        return;
                    }
                    if matches!(action, Action::Rename | Action::Delete) {
                        let target = target.with(|target| target.clone());
                        if let Some(target) = target.filter(|target| {
                            target.path != crate::FilesTreePath::Root
                                && model.with_untracked(|m| target.present(m))
                        }) && let Some(mutators) = mutators.with(|m| m.clone())
                        {
                            refused(if matches!(action, Action::Rename) {
                                (mutators.rename)(target, trigger)
                            } else {
                                (mutators.delete)(target, trigger)
                            });
                        }
                        return;
                    }
                    refused(model.with_untracked(|model| {
                        target.with(|target| {
                            submit.with(|submit| {
                                open.with(|open| {
                                    invoke(target.as_ref(), action, model, submit, open, &|text| {
                                        // Request the clipboard write without waiting for confirmation.
                                        drop(set_clipboard_text(text));
                                    })
                                })
                            })
                        })
                    }));
                })
                .into_element()
        })
        .collect()
}

pub(super) fn context(
    menus: Menus,
    row: ReadSignal<TreeRow>,
    trigger: impl IntoElement,
    model: Prop<FilesModel>,
    actions: Actions,
    refused: impl Fn(Result<(), UiText>) + Copy + 'static,
    copy: CopySignal,
) -> impl IntoElement {
    let Actions {
        submit,
        open_file,
        create,
        mutators,
    } = actions;
    let trigger_ref = element_ref();
    let (scope, item, _, _) = row.get_untracked();
    let identity = (scope, item.key);
    let opening_identity = identity.clone();
    let showing = menus.clone();
    let is_open = move || {
        showing.open.get()
            && showing.captured.with(|target| {
                target
                    .as_ref()
                    .is_some_and(|t| (t.scope.clone(), t.key.clone()) == identity)
            })
    };
    let popup = menus.popup.clone();
    let opening = menus.clone();
    let opened = popup.clone();
    let closed = popup.clone();
    let canceled = popup.clone();
    let positioned = popup.clone();
    let armed = menus.armed;
    let occlusion = use_context::<Occlusion>();
    octarium_ui_theme::occlusion::context_menu(move |event| {
        if let nsh_base::ContextMenuEvents::Position(_, bounds, _) = event {
            positioned.set_bounds(bounds);
        }
    })
    .open(move || Some(is_open()))
    .disabled_style(move |s| {
        s.opacity(move || style::availability_opacity(model.with(|m| !m.connected()), 1.0))
    })
    .disabled(move || model.with(|m| !m.connected() || m.files_composing()))
    .on_open_change(move |event: &nsh_base::ContextMenuEvents| {
        if let nsh_base::ContextMenuEvents::OpenChange(next, _) = event {
            // One shared context owner cannot transfer a live/animating
            // lease to another row. Leave the original untouched; a fresh
            // opening is admitted only after its own close and release.
            let same_row = opening.captured.with_untracked(|target| {
                target.as_ref().is_some_and(|target| {
                    (&target.scope, &target.key) == (&opening_identity.0, &opening_identity.1)
                })
            });
            if opening.open.get_untracked() && !same_row {
                return;
            }
            let next = *next
                && !model.with_untracked(|m| !m.connected() || m.files_composing())
                && (opening.open.get_untracked()
                    || !occlusion.is_some_and(|owner| owner.blocked()));
            if next {
                let (scope, item, _, _) = row.get_untracked();
                opening
                    .captured
                    .set(Some(ResourceTarget::new(scope, &item)));
            }
            armed.set(false);
            opening.witness.set(None);
            opening.popup.open_change(next);
            opening.open.set(next);
        }
    })
    .on_open(move || {
        opened.opened();
        armed.set(true);
    })
    .on_close(move || {
        armed.set(false);
        closed.closed();
    })
    .on_cancel(move || canceled.canceled())
    .popup_style(|s| s.modern_menu_card())
    .trigger(view().element_ref(&trigger_ref).child(trigger))
    .child(popup.guard())
    .child(dynamic(move || {
        view().flex_col().flex_none().children(untracked(|| {
            inventory(
                model,
                menus.captured.get_untracked(),
                Actions {
                    submit: submit.clone(),
                    open_file: open_file.clone(),
                    create: create.clone(),
                    mutators: mutators.clone(),
                },
                &menus,
                trigger_ref,
                refused,
                copy,
            )
        }))
    }))
}

#[cfg(test)]
mod tests;
