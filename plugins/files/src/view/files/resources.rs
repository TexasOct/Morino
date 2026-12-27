//! One immutable observation per opening, shared by row and header menus.
use std::{cell::RefCell, rc::Rc};

use morino_domain::workspace::WorkspaceFileId;
use morino_plugin_sdk::i18n::{I18n, message::UiText};
use morino_ui_kit::{
    occlusion::{ExitState, Occlusion, Popup, PopupExit},
    style::{self, ModernStyled},
};
use nsh_base::ContextMenuEvents;
use nsh_core::prelude::*;

use super::{Create, CreateTarget, FileCreateKind, Open, ResourceError, Submit, TreeRow};
use crate::{
    FilesTreePath, TreeProjectionItem, TreeProjectionKey, TreeProjectionKind,
    browser::{FilesAction, FilesIntent, FilesScope},
    mutate::{CaptureError, MutationTarget},
    view::FilesModel,
};

type CopySignal = ReadSignal<Rc<RefCell<I18n>>>;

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
    pub key: TreeProjectionKey,
    pub path: FilesTreePath,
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
    fn label(self) -> crate::i18n::FilesMessage {
        match self {
            Self::NewFile => crate::i18n::FilesMessage::FileNewFile,
            Self::NewFolder => crate::i18n::FilesMessage::FileNewFolder,
            Self::Open => crate::i18n::FilesMessage::FileResourceOpen,
            Self::Refresh => crate::i18n::FilesMessage::FileResourceRefresh,
            Self::Absolute => crate::i18n::FilesMessage::FileCopyAbsolutePath,
            Self::Relative => crate::i18n::FilesMessage::FileCopyRelativePath,
            Self::Rename => crate::i18n::FilesMessage::FileResourceRename,
            Self::Delete => crate::i18n::FilesMessage::FileResourceDelete,
            Self::Copy => crate::i18n::FilesMessage::FileResourceCopy,
            Self::Paste => crate::i18n::FilesMessage::FileResourcePaste,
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
) -> Result<String, crate::i18n::FilesMessage> {
    match action {
        Action::Absolute => {
            let root = model
                .files()
                .workspace_root
                .as_ref()
                .ok_or(crate::i18n::FilesMessage::FileResourceRootUnavailable)?
                .to_str()
                .ok_or(crate::i18n::FilesMessage::FileResourcePathEncoding)?;
            if !morino_paths::remote::is_remote_absolute(root) {
                return Err(crate::i18n::FilesMessage::FileResourceRootUnavailable);
            }
            if target.path == FilesTreePath::Root {
                let sep = morino_paths::remote::separator_for(root);
                return Ok(if root.ends_with('/') || root.ends_with('\\') {
                    root.to_owned()
                } else {
                    format!("{root}{sep}")
                });
            }
            let relative = target
                .path
                .as_relative_path()
                .to_str()
                .ok_or(crate::i18n::FilesMessage::FileResourcePathEncoding)?;
            Ok(morino_paths::remote::remote_join(root, relative))
        }
        _ if target.path == FilesTreePath::Root => Ok(".".to_owned()),
        _ => target
            .path
            .as_relative_path()
            .to_str()
            .map(str::to_owned)
            .ok_or(crate::i18n::FilesMessage::FileResourcePathEncoding),
    }
}
fn reason(
    target: Option<&ResourceTarget>,
    action: Action,
    model: &FilesModel,
    has_mutators: bool,
) -> Option<crate::i18n::FilesMessage> {
    let unavailable = match action {
        Action::Rename if !has_mutators => {
            Some(crate::i18n::FilesMessage::FileResourceRenameUnavailable)
        }
        Action::Delete if !has_mutators => {
            Some(crate::i18n::FilesMessage::FileResourceDeleteUnavailable)
        }
        Action::Copy => Some(crate::i18n::FilesMessage::FileResourceCopyUnavailable),
        Action::Paste => Some(crate::i18n::FilesMessage::FileResourcePasteUnavailable),
        _ => None,
    };
    if unavailable.is_some() {
        return unavailable;
    }
    let Some(target) = target.filter(|target| target.present(model)) else {
        return Some(crate::i18n::FilesMessage::FileResourceStale);
    };
    if matches!(action, Action::Rename | Action::Delete) && target.path == FilesTreePath::Root {
        return Some(crate::i18n::FilesMessage::FileResourceStale);
    }
    if matches!(action, Action::NewFolder) && !model.files().can_create_directory {
        return Some(crate::i18n::FilesMessage::FileCreateDirectoryUnsupported);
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
        return Err(UiText::from_ref(reason));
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
        Action::Open => WorkspaceFileId::new(target.path.as_relative_path())
            .map_err(|error| UiText::verbatim(error.to_string()))
            .and_then(|file| open(target.scope.clone(), file)),
        Action::Absolute | Action::Relative => {
            clipboard(path_text(target, action, model).map_err(UiText::from_ref)?);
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
            spawn(async move {
                let _ = open.try_set(false);
            });
        } else if armed.get() {
            if let Some(original) = witness.get() {
                if original.state() != ExitState::Waiting
                    || popup.exit().as_ref() != Some(&original)
                {
                    spawn(async move {
                        let _ = open.try_set(false);
                    });
                }
            } else if let Some(original) = popup.exit() {
                spawn(async move {
                    let _ = witness.try_set(Some(original));
                });
            } else if popup.obscured() {
                spawn(async move {
                    let _ = open.try_set(false);
                });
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
                        .is_some_and(|t| t.path != FilesTreePath::Root)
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
                    let label = i18n.tr_ref(action.label(), &[]);
                    let reason = model.with(|model| {
                        target.with(|target| reason(target.as_ref(), action, model, has_mutators))
                    });
                    match reason {
                        Some(reason) => format!("{label} · {}", i18n.tr_ref(reason, &[])),
                        None => label,
                    }
                })
            };
            let unavailable = move || {
                model.with(|model| {
                    target.with(|target| {
                        reason(target.as_ref(), action, model, has_mutators).is_some()
                    })
                })
            };
            morino_ui_kit::menu::reactive_menu_item(Some(action.icon()), label)
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(unavailable(), 1.0))
                })
                .disabled(move || blocked() || unavailable())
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
                            target.path != FilesTreePath::Root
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
    morino_ui_kit::occlusion::context_menu(move |event| {
        if let ContextMenuEvents::Position(_, bounds, _) = event {
            positioned.set_bounds(bounds);
        }
    })
    .open(move || Some(is_open()))
    .disabled_style(move |s| {
        s.opacity(move || style::availability_opacity(model.with(|m| !m.connected()), 1.0))
    })
    .disabled(move || model.with(|m| !m.connected() || m.files_composing()))
    .on_open_change(move |event: &ContextMenuEvents| {
        if let ContextMenuEvents::OpenChange(next, _) = event {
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
mod tests {
    use std::cell::RefCell;

    use morino_domain::workspace::WorkspaceFileId;
    use morino_plugin_sdk::i18n::I18n;

    use super::{
        super::tests::{Model, model},
        *,
    };
    use crate::TreeProjectionKey;

    #[test]
    fn captured_directory_expands_never_collapses_and_lexical_symlink_paths_copy() {
        let mut model = model();
        model.files.workspace_root = Some("/observed/root".into());
        let scope = model.files.scope.clone().unwrap();
        let row = &mut model.files.tree.as_mut().unwrap().children[0];
        row.expanded = true;
        row.is_symlink = true;
        let target = ResourceTarget::new(scope.clone(), row);
        let effects = Rc::new(RefCell::new(Vec::new()));
        let intents = effects.clone();
        let submit: Submit = Rc::new(move |intent| {
            intents.borrow_mut().push(intent);
            Ok(())
        });
        let open: Open = Rc::new(|_, _| panic!("directory must not open an editor"));
        let copied = RefCell::new(Vec::new());
        let clipboard = |text| copied.borrow_mut().push(text);
        for action in [Action::Open, Action::Absolute, Action::Relative] {
            invoke(Some(&target), action, &model, &submit, &open, &clipboard).unwrap();
        }
        assert_eq!(*copied.borrow(), ["/observed/root/src", "src"]);
        assert!(matches!(effects.borrow()[0].action, FilesAction::Expand));
        assert_eq!(effects.borrow()[0].key, target.key);
        model.files.tree.as_mut().unwrap().children[0].is_symlink = false;
        assert_eq!(
            reason(Some(&target), Action::Open, &model, false),
            Some(crate::i18n::FilesMessage::FileResourceStale)
        );
    }

    #[test]
    fn exact_target_fences_connection_request_workspace_scope_visibility_and_ime() {
        let model = model();
        let scope = model.files.scope.clone().unwrap();
        let target = ResourceTarget::new(scope, &model.files.tree.as_ref().unwrap().children[0]);
        assert!(target.present(&model));
        type Mutation = Box<dyn Fn(&mut Model)>;
        let mutations: Vec<Mutation> = vec![
            Box::new(|m| m.connected = false),
            Box::new(|m| m.composing = true),
            Box::new(|m| m.request += 1),
            Box::new(|m| m.selected = None),
            Box::new(|m| m.files.scope.as_mut().unwrap().incarnation += 1),
            Box::new(|m| m.files.tree.as_mut().unwrap().children.clear()),
            Box::new(|m| {
                m.files.tree.as_mut().unwrap().children[0].kind = TreeProjectionKind::File
            }),
            Box::new(|m| {
                m.files.tree.as_mut().unwrap().children[0].path = crate::FilesTreePath::Root
            }),
        ];
        for mutate in mutations {
            let mut stale = model.clone();
            mutate(&mut stale);
            for action in [Action::Open, Action::Absolute, Action::Relative] {
                assert_eq!(
                    reason(Some(&target), action, &stale, false),
                    Some(crate::i18n::FilesMessage::FileResourceStale)
                );
                let submit: Submit = Rc::new(|_| panic!("stale intent"));
                let open: Open = Rc::new(|_, _| panic!("stale open"));
                assert!(
                    invoke(Some(&target), action, &stale, &submit, &open, &|_| panic!(
                        "stale copy"
                    ))
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn root_relative_dot_and_absolute_requires_typed_root_not_display_name() {
        let mut model = model();
        let target = ResourceTarget::new(
            model.files.scope.clone().unwrap(),
            model.files.tree.as_ref().unwrap(),
        );
        assert_eq!(path_text(&target, Action::Relative, &model).unwrap(), ".");
        model.files.tree.as_mut().unwrap().name = "/misleading/display".into();
        assert_eq!(
            reason(Some(&target), Action::Absolute, &model, false),
            Some(crate::i18n::FilesMessage::FileResourceRootUnavailable)
        );
        model.files.workspace_root = Some("/typed/root".into());
        assert_eq!(
            path_text(&target, Action::Absolute, &model).unwrap(),
            "/typed/root/"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_absolute_root_refuses_without_replacement_encoding() {
        use std::os::unix::ffi::OsStringExt;
        let mut model = model();
        model.files.workspace_root =
            Some(std::ffi::OsString::from_vec(b"/bad/\xff".to_vec()).into());
        let target = ResourceTarget::new(
            model.files.scope.clone().unwrap(),
            &model.files.tree.as_ref().unwrap().children[0],
        );
        assert_eq!(
            reason(Some(&target), Action::Absolute, &model, false),
            Some(crate::i18n::FilesMessage::FileResourcePathEncoding)
        );
        assert_eq!(path_text(&target, Action::Relative, &model).unwrap(), "src");
    }

    #[test]
    fn inactive_file_open_uses_captured_lexical_file_not_editor_or_parent() {
        let mut model = model();
        let scope = model.files.scope.clone().unwrap();
        let row = &mut model.files.tree.as_mut().unwrap().children[0];
        row.kind = TreeProjectionKind::File;
        row.path = crate::FilesTreePath::entry("link/file.rs").unwrap();
        row.key = TreeProjectionKey::Node(row.path.clone());
        row.is_symlink = true;
        let target = ResourceTarget::new(scope.clone(), row);
        model.active_file = Some(WorkspaceFileId::new("different.rs").unwrap());
        let opened = Rc::new(RefCell::new(Vec::new()));
        let sink = opened.clone();
        let open: Open = Rc::new(move |scope, file| {
            sink.borrow_mut().push((scope, file));
            Ok(())
        });
        let submit: Submit = Rc::new(|_| panic!("file must not submit tree intent"));
        invoke(Some(&target), Action::Open, &model, &submit, &open, &|_| {
            panic!("open must not copy")
        })
        .unwrap();
        assert_eq!(opened.borrow()[0].0, scope);
        assert_eq!(
            opened.borrow()[0].1.as_path(),
            std::path::Path::new("link/file.rs")
        );
        assert_eq!(
            target.create_target().parent_relative().as_deref(),
            Some("link")
        );
    }

    #[test]
    fn inventory_labels_and_precise_unsupported_reasons_exist_in_every_locale() {
        use morino_domain::settings::locale::SupportedLocale;
        let model = model();
        for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
            let mut copy = I18n::new(locale);
            for action in Action::ALL {
                assert!(!copy.tr_ref(action.label(), &[]).is_empty());
            }
            for action in [Action::Rename, Action::Delete, Action::Copy, Action::Paste] {
                let id = reason(None, action, &model, false).unwrap();
                let text = copy.tr_ref(id, &[]);
                assert!(!text.is_empty() && text != id.key());
            }
        }
    }

    #[test]
    fn rename_and_delete_require_mutators_and_non_root_targets() {
        let model = model();
        let scope = model.files.scope.clone().unwrap();
        let root = model.files.tree.as_ref().unwrap();
        let root_target = ResourceTarget::new(scope.clone(), root);
        let child_target = ResourceTarget::new(scope, &root.children[0]);
        for action in [Action::Rename, Action::Delete] {
            assert_eq!(
                reason(Some(&root_target), action, &model, true),
                Some(crate::i18n::FilesMessage::FileResourceStale)
            );
            assert_eq!(reason(Some(&child_target), action, &model, true), None);
        }
    }
}
