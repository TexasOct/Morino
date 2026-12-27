//! Files surface: the workspace file tree as the backend projects it.
//!
//! The current Modern pane consumes the original shared tree projection reactively.
//! Local state retains the exact activated row for creation and admission feedback.
//! File activation opens
//! the workspace editor, never a session composer.

use std::{cell::RefCell, path::Path, rc::Rc};

use morino_domain::workspace::WorkspaceFileId;
use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use morino_ui_kit::{
    self as ui_kit,
    design::FeedbackLevel,
    style::{
        self, ColorRole,
        dimension::{FILE_TREE_ICON, FILE_TREE_ROW_HEIGHT, MOBILE_ICON_MD, MOBILE_ROW_HEIGHT},
        space,
        weight::SELECTED_ROW,
    },
};
use morino_ui_surface::plugin::LinkPhase;

use super::{FilesFeedback, FilesLinkState, FilesModel};
use crate::{
    DirectoryFailure, FilesTreePath, TreeProjectionKey,
    browser::{FilesAction, FilesIntent, FilesScope, FilesView},
    navigator::projection::{TreeProjectionItem, TreeProjectionKind},
    style::dimension::FILE_TREE_HIDDEN_OPACITY,
};

const FILE_TREE_INSET_X: f32 = 12.75;
pub(crate) mod icons;
mod media;
mod resources;
pub use media::{mime_for_image_path, register_image_loader, resolve_image_file_id};
use morino_api::files::operations::FileCreateKind;
pub use resources::{Delete, Rename, ResourceMutators, ResourceTarget};
mod errors;
pub use errors::ResourceError;
mod dialogs;
pub mod form;
pub use dialogs::{CreateCopy, DeleteCopy, DeleteStatus, create_copy, delete_copy, delete_status};
mod tab;
pub use tab::{
    CloseSnapshot, FileCopy, FileTab, KIND_ID, RenameDraft, RenameStatus, close_summary,
    file_close_prompt, file_entry_name, rename_caret_end, unsaved_documents, validate_entry_name,
    validate_entry_rename,
};
mod toolbar;

pub use icons::file_source;
use nsh_core::prelude::*;

/// One workspace file tree. The browser belongs to the connection; this surface
/// only reads its latest projection and submits exact intents. `submit` admits a
/// tree intent into the browser; `open` hands a file to the workspace editor and
/// navigates there, both owned by the App. The body fills the App's inspector
/// card, which owns the pane's geometry, surface and segment heading.
pub fn files_panel(
    model: Prop<FilesModel>,
    submit: Submit,
    open: Open,
    create: Create,
    visible: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
) -> impl IntoElement {
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(space::XS))
        .px(px(FILE_TREE_INSET_X))
        .pb(px(space::SM))
        .style_when(style::is_mobile_layout, |s| {
            s.gap(px(space::SM))
                .px(px(space::MOBILE_PAGE_X))
                .pb(px(0.0))
        })
        .style_when(move || !visible.get(), |s| s.hidden())
        .child(contents(model, submit, open, create, copy))
}

pub type Submit = Rc<dyn Fn(FilesIntent) -> Result<(), UiText>>;
pub type Open = Rc<dyn Fn(FilesScope, WorkspaceFileId) -> Result<(), UiText>>;

/// A lexical tree observation, not directory authority. Capture pins the actual
/// parent at the daemon; a stale observation must never become a root request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateTarget {
    pub scope: FilesScope,
    pub key: TreeProjectionKey,
    pub path: FilesTreePath,
    pub kind: TreeProjectionKind,
    pub create_kind: FileCreateKind,
}
impl CreateTarget {
    pub fn current_in(&self, files: &FilesView) -> bool {
        files.scope.as_ref() == Some(&self.scope)
            && (self.create_kind == FileCreateKind::File || files.can_create_directory)
            && files.tree.as_ref().is_some_and(|root| self.matches(root))
    }

    fn new(scope: FilesScope, item: &TreeProjectionItem) -> Self {
        Self {
            scope,
            key: item.key.clone(),
            path: item.path.clone(),
            kind: item.kind.clone(),
            create_kind: FileCreateKind::File,
        }
    }
    pub fn parent_relative(&self) -> Option<String> {
        let path = self.path.as_relative_path();
        let parent = match self.kind {
            TreeProjectionKind::Directory => path,
            TreeProjectionKind::File => path.parent()?,
            _ => return None,
        };
        parent.to_str().map(str::to_owned)
    }
    /// Check only visible projected rows (plus the explicit root).
    pub fn matches(&self, root: &TreeProjectionItem) -> bool {
        if self.key == root.key && self.path == root.path && self.kind == root.kind {
            return self.parent_relative().is_some();
        }
        root.expanded && root.children.iter().any(|child| self.matches(child))
    }
}
pub type Create = Rc<dyn Fn(CreateTarget, ElementRef) -> Result<(), UiText>>;

/// Client-owned naming state, mounted in the tree at the captured parent.
#[derive(Clone)]
pub struct InlineCreate(pub Rc<InlineCreateSlot>);
pub type InlineCreateSlot = dyn Fn(Option<(FilesScope, TreeProjectionKey, usize)>) -> AnyElement;

/// Client-owned inline rename state, replacing the target row in-place at its depth.
#[derive(Clone)]
pub struct InlineRename {
    pub active: Rc<InlineRenameActive>,
    pub slot: Rc<InlineRenameSlot>,
}
pub type InlineRenameActive = dyn Fn(&FilesScope, &TreeProjectionKey) -> bool;
pub type InlineRenameSlot = dyn Fn(FilesScope, TreeProjectionKey, usize) -> AnyElement;

fn contents(
    model: Prop<FilesModel>,
    submit: Submit,
    open: Open,
    create: Create,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
) -> impl IntoElement {
    let feedback = stored(use_context::<FilesFeedback>());
    let refused = move |result: Result<(), UiText>| {
        if let Err(error) = result {
            feedback.with(|feedback| {
                if let Some(feedback) = feedback {
                    (feedback.0)(error, FeedbackLevel::Warning);
                }
            });
        }
    };
    let toolbar_submit = submit.clone();
    let row_create = create.clone();
    let row_mutators = use_context::<ResourceMutators>();
    let inline = use_context::<InlineCreate>();
    let inline_rename = use_context::<InlineRename>();
    let root_input = inline.as_ref().map(|inline| (inline.0)(None));
    let selected_target = signal(None::<ResourceTarget>);
    let menus = resources::Menus::new(model);
    let row_menus = menus.clone();
    // Retain exact tree content while live admission still reads the model.
    let tree = tree_source(model);
    let loading_root = computed(move || {
        tree.with(Option::is_none)
            && model.with(|model| {
                model.connected()
                    && model.selected().is_some()
                    && model.files().loading.as_ref() == Some(&FilesTreePath::Root)
            })
    });
    let empty_root = computed(move || {
        tree.with(|tree| {
            tree.as_ref()
                .is_some_and(|(_, root)| root.children.is_empty())
        })
    });
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(toolbar::toolbar(
            model,
            tree,
            toolbar_submit,
            create,
            selected_target,
            refused,
            copy,
        ))
        .child(when(
            move || model.with(|model| model.selected().is_some() && !model.connected()),
            {
                let link_state = use_context::<FilesLinkState>();
                move || {
                    dynamic(move || {
                        let phase = link_state
                            .map(|state| state.0.get())
                            .unwrap_or(LinkPhase::Disconnected);
                        let (tone, id) = if phase.is_recovering() {
                            (
                                ColorRole::Muted,
                                phase
                                    .panel_notice_message()
                                    .unwrap_or(MessageId::ShellReconnecting),
                            )
                        } else {
                            (ColorRole::Warning, MessageId::ShellNotConnected)
                        };
                        ui_kit::surface::pane_notice(tone, move || {
                            copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
                        })
                    })
                }
            },
        ))
        .child(when(
            move || loading_root.get(),
            move || {
                ui_kit::surface::loading_state(move || {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::i18n::FilesMessage::FileLoadingFolder, &[])
                    })
                })
            },
        ))
        .child(
            // Vertical viewport for the whole tree: expanded folders can push the
            // rows past the pane's height, so the tree must scroll up and down.
            style::quiet_scroll()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(move || loading_root.get(), |s| s.hidden())
                .child(
                    // Inside it, a horizontal viewport keeps long paths readable
                    // instead of truncating them to the column width.
                    style::quiet_scroll_x()
                        .min_w(px(0.0))
                        // The scroll content is one column: a horizontal scroller
                        // lays its children out in a row, which would stack the
                        // tree sideways.
                        .child(
                            view()
                                .flex_col()
                                .min_w(relative(1.0))
                                .style_when(style::is_mobile_layout, |s| {
                                    s.pb(move || px(safe_area().bottom.0 + space::MOBILE_GROUP_GAP))
                                })
                                .children(root_input)
                                .child(each(
                                    move || {
                                        tree.with(|tree| {
                                            tree.as_ref()
                                                .map(|(scope, root)| project_tree(scope, root))
                                                .unwrap_or_default()
                                        })
                                    },
                                    |(scope, item, _, _)| (scope.clone(), item.key.clone()),
                                    move |row, _| {
                                        let (scope, item, depth, _) = row.get_untracked();
                                        let rename_scope = scope.clone();
                                        let rename_key = item.key.clone();
                                        let rename_probe = inline_rename.clone();
                                        let is_renaming = computed(move || {
                                            rename_probe.as_ref().is_some_and(|rename| {
                                                (rename.active)(&rename_scope, &rename_key)
                                            })
                                        });
                                        let rename_slot = inline_rename.clone().map(|rename| {
                                            let slot_scope = scope.clone();
                                            let slot_key = item.key.clone();
                                            when(
                                                move || is_renaming.get(),
                                                move || {
                                                    (rename.slot)(
                                                        slot_scope.clone(),
                                                        slot_key.clone(),
                                                        row.get().2,
                                                    )
                                                },
                                            )
                                        });
                                        let input = inline.as_ref().and_then(|inline| {
                                            (item.kind == TreeProjectionKind::Directory).then(
                                                || (inline.0)(Some((scope, item.key, depth + 1))),
                                            )
                                        });
                                        view()
                                            .flex_col()
                                            .child(
                                                view()
                                                    .style_when(
                                                        move || is_renaming.get(),
                                                        |s| s.hidden(),
                                                    )
                                                    .child(resources::context(
                                                        row_menus.clone(),
                                                        row,
                                                        view().child(tree_row(
                                                            row,
                                                            model,
                                                            submit.clone(),
                                                            open.clone(),
                                                            selected_target,
                                                            refused,
                                                            copy,
                                                        )),
                                                        model,
                                                        resources::Actions {
                                                            submit: submit.clone(),
                                                            open_file: open.clone(),
                                                            create: row_create.clone(),
                                                            mutators: row_mutators.clone(),
                                                        },
                                                        refused,
                                                        copy,
                                                    )),
                                            )
                                            .children(rename_slot)
                                            .children(input)
                                    },
                                )),
                        )
                        .child(when(
                            move || empty_root.get() && !loading_root.get(),
                            move || {
                                ui_kit::surface::empty_state(
                                    "folder",
                                    move || {
                                        copy.with(|i18n| {
                                            i18n.borrow_mut().tr_ref(
                                                crate::i18n::FilesMessage::FileEmptyFolder,
                                                &[],
                                            )
                                        })
                                    },
                                    String::new,
                                )
                            },
                        )),
                ),
        )
}

type TreeSource = (FilesScope, Rc<TreeProjectionItem>);

fn tree_source(model: Prop<FilesModel>) -> Memo<Option<TreeSource>> {
    let previous = RefCell::new(None::<TreeSource>);
    computed(move || {
        model.with(|model| {
            let files = model.files();
            let source = files
                .scope
                .as_ref()
                .filter(|scope| {
                    model.request() == scope.request && model.selected() == Some(&scope.workspace)
                })
                .zip(files.cached_tree.as_deref().or(files.tree.as_ref()));
            let mut previous = previous.borrow_mut();
            match source {
                Some((scope, tree)) => {
                    // Compare borrowed content before taking an owned snapshot.
                    // FilesView owns its tree, so no pointer/revision heuristic
                    // may stand in for the exact source and content equality.
                    if !previous.as_ref().is_some_and(|(old_scope, old_tree)| {
                        old_scope == scope && old_tree.as_ref() == tree
                    }) {
                        *previous = Some((scope.clone(), Rc::new(tree.clone())));
                    }
                }
                None => *previous = None,
            }
            previous.clone()
        })
    })
}

#[cfg(test)]
thread_local! { static ROW_PROJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
fn projection_rows(model: &FilesModel) -> Vec<TreeRow> {
    let Some(scope) = model.files().scope.as_ref().filter(|scope| {
        model.request() == scope.request && model.selected() == Some(&scope.workspace)
    }) else {
        return Vec::new();
    };
    model
        .files()
        .tree
        .as_ref()
        .map(|root| project_tree(scope, root))
        .unwrap_or_default()
}

fn shallow_item(item: &TreeProjectionItem) -> TreeProjectionItem {
    TreeProjectionItem {
        key: item.key.clone(),
        path: item.path.clone(),
        name: item.name.clone(),
        kind: item.kind.clone(),
        is_symlink: item.is_symlink,
        expanded: item.expanded,
        children: Vec::new(),
    }
}

fn project_tree(scope: &FilesScope, root: &TreeProjectionItem) -> Vec<TreeRow> {
    #[cfg(test)]
    ROW_PROJECTIONS.set(ROW_PROJECTIONS.get() + 1);
    fn append(
        out: &mut Vec<(FilesScope, TreeProjectionItem, usize, bool)>,
        scope: &FilesScope,
        item: &TreeProjectionItem,
        depth: usize,
    ) {
        out.push((scope.clone(), shallow_item(item), depth, false));
        if item.expanded {
            for child in &item.children {
                append(out, scope, child, depth + 1);
            }
        }
    }
    let mut rows = Vec::new();
    // The root is an observation/refresh identity, not a visible row.
    for child in &root.children {
        append(&mut rows, scope, child, 0);
    }
    rows
}

type TreeRow = (FilesScope, TreeProjectionItem, usize, bool);

fn row_copy(item: &TreeProjectionItem) -> (UiText, ColorRole) {
    match &item.kind {
        TreeProjectionKind::Directory => (
            UiText::verbatim(if item.path == FilesTreePath::Root {
                // Presentation only: the absolute backend label never becomes
                // a relative path or replaces the root's exact intent key.
                Path::new(&item.name)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&item.name)
                    .to_owned()
            } else {
                item.name.clone()
            }),
            ColorRole::Body,
        ),
        TreeProjectionKind::File => (UiText::verbatim(item.name.clone()), ColorRole::Body),
        TreeProjectionKind::Loading => (
            UiText::from_ref(crate::i18n::FilesMessage::FileLoadingFolder),
            ColorRole::Muted,
        ),
        TreeProjectionKind::Error { error } => (
            match error {
                DirectoryFailure::Denied => {
                    UiText::from_ref(crate::i18n::FilesMessage::FileAccessDenied)
                }
                DirectoryFailure::Missing => {
                    UiText::from_ref(crate::i18n::FilesMessage::FileFolderNotFound)
                }
                DirectoryFailure::Unreadable(reason) => {
                    UiText::from_ref(crate::i18n::FilesMessage::FileFolderUnreadable)
                        .with_arg("reason", UiValue::Text(reason.clone()))
                }
            },
            ColorRole::Danger,
        ),
        TreeProjectionKind::UnsupportedFilename { count } => (
            UiText::from_ref(crate::i18n::FilesMessage::FileUnsupportedFilenames)
                .with_arg("count", UiValue::Unsigned(*count as u64)),
            ColorRole::Muted,
        ),
        TreeProjectionKind::Sentinel => (
            UiText::from_ref(crate::i18n::FilesMessage::FileFolderNotLoaded),
            ColorRole::Quiet,
        ),
    }
}

fn tree_row(
    row: ReadSignal<TreeRow>,
    model: Prop<FilesModel>,
    submit: Submit,
    open: Open,
    selected_target: Signal<Option<ResourceTarget>>,
    refused: impl Fn(Result<(), UiText>) + Copy + 'static,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
) -> impl IntoElement {
    // Only content/state props react. A same-identity row never remounts its command.
    let (scope, item, _, _) = row.get_untracked();
    let key = item.key;
    let directory = computed(move || matches!(row.get().1.kind, TreeProjectionKind::Directory));
    let file = computed(move || matches!(row.get().1.kind, TreeProjectionKind::File));
    let selected = computed(move || {
        let (scope, item, _, _) = row.get();
        selected_target.with(|target| target.as_ref() == Some(&ResourceTarget::new(scope, &item)))
    });
    let ready_without_ime = {
        let scope = scope.clone();
        computed(move || {
            model.with(|model| {
                model.request() == scope.request
                    && model.selected() == Some(&scope.workspace)
                    && model.files().scope.as_ref() == Some(&scope)
                    && model.files().cached_tree.is_none()
                    && model.connected()
                    && model.files().tree.as_ref().is_some_and(|root| {
                        let (_, item, _, _) = row.get();
                        CreateTarget::new(scope.clone(), &item).matches(root)
                    })
            })
        })
    };
    let available =
        computed(move || ready_without_ime.get() && model.with(|model| !model.files_composing()));
    let dispatch = {
        let submit = submit.clone();
        let scope = scope.clone();
        move |action| {
            if !available.get_untracked() {
                return;
            }
            let result = submit(FilesIntent {
                scope: scope.clone(),
                key: key.clone(),
                action,
            });
            refused(result);
        }
    };
    let toggle = dispatch;
    let target_label = move |id: crate::i18n::FilesMessage| {
        copy.with(|i18n| {
            i18n.borrow_mut().render(&UiText::from_ref(id).with_arg(
                "path",
                UiValue::Text(row.get().1.path.as_relative_path().display().to_string()),
            ))
        })
    };
    view()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .h(move || {
            px(if style::is_mobile_layout() {
                MOBILE_ROW_HEIGHT
            } else {
                FILE_TREE_ROW_HEIGHT
            })
        })
        .child(dynamic(move || style::files_tree_guides(row.get().2)))
        .child(
            style::files_tree_row()
                .flex_1()
                .text_color(move || {
                    style::color(if selected.get() {
                        ColorRole::Text
                    } else {
                        row_copy(&row.get().1).1
                    })
                })
                .bg(move || {
                    if selected.get() {
                        style::color(ColorRole::Selection).into()
                    } else {
                        AdaptiveColor::TRANSPARENT
                    }
                })
                .style_when(move || selected.get(), |s| s.font_weight(SELECTED_ROW))
                .selected(|style| style.bg(style::color(ColorRole::Selection)))
                .hover(move |style| {
                    style.bg(move || {
                        if selected.get() {
                            style::color(ColorRole::Selection).into()
                        } else {
                            style::wash_surface()
                        }
                    })
                })
                .role(move || {
                    if directory.get() || file.get() {
                        AccessibilityRole::Button
                    } else {
                        AccessibilityRole::Text
                    }
                })
                .accessibility_state(move || nsh_core::AccessibilityState {
                    selected: selected.get(),
                    expanded: directory.get().then(|| row.get().1.expanded),
                    ..nsh_core::AccessibilityState::default()
                })
                .disabled_style(move |s| {
                    s.opacity(move || {
                        style::availability_opacity(
                            !ready_without_ime.get() || !(directory.get() || file.get()),
                            1.0,
                        )
                    })
                })
                .disabled(move || !available.get() || !(directory.get() || file.get()))
                .label(move || {
                    if directory.get() {
                        target_label(crate::i18n::FilesMessage::FileToggleDirectory)
                    } else if file.get() {
                        target_label(crate::i18n::FilesMessage::FileOpenPath)
                    } else {
                        copy.with(|i18n| i18n.borrow_mut().render(&row_copy(&row.get().1).0))
                    }
                })
                .on_press(move || {
                    if !available.get_untracked() {
                        return;
                    }
                    let item = row.get_untracked().1;
                    if matches!(
                        item.kind,
                        TreeProjectionKind::Directory | TreeProjectionKind::File
                    ) {
                        selected_target.set(Some(ResourceTarget::new(scope.clone(), &item)));
                    }
                    if matches!(item.kind, TreeProjectionKind::Directory) {
                        toggle(if item.expanded {
                            FilesAction::Collapse
                        } else {
                            FilesAction::Expand
                        });
                    } else if matches!(item.kind, TreeProjectionKind::File) {
                        let result = WorkspaceFileId::new(item.path.as_relative_path())
                            .map_err(|error| UiText::verbatim(error.to_string()))
                            .and_then(|file| open(scope.clone(), file));
                        refused(result);
                    }
                })
                .child(style::tree_disclosure_slot().child(when(
                    move || directory.get(),
                    move || style::tree_disclosure_chevron(move || row.get().1.expanded),
                )))
                .child(
                    nsh_core::element::svg(move || {
                        let item = row.get().1;
                        icons::source(&item.kind, &item.name, item.expanded, item.is_symlink)
                    })
                    .size(px(FILE_TREE_ICON))
                    .style_when(style::is_touch_layout, |s| s.size(px(MOBILE_ICON_MD)))
                    .text_color(move || {
                        row.with(|row| style::color(icons::color_role(&row.1.kind)))
                    })
                    .style_when(
                        move || {
                            matches!(row.get().1.kind, TreeProjectionKind::Loading)
                                && style::animations_active()
                        },
                        |s| s.animate_spin(),
                    )
                    .opacity(move || dot_entry_opacity(&row.get().1.name))
                    .flex_none(),
                )
                .child(
                    text(move || {
                        copy.with(|i18n| i18n.borrow_mut().render(&row_copy(&row.get().1).0))
                    })
                    // The pane scrolls sideways; a name is never cut to fit it,
                    // and its natural width is what makes the canvas wider.
                    .flex_none()
                    .whitespace_nowrap()
                    .opacity(move || dot_entry_opacity(&row.get().1.name)),
                ),
        )
}

fn dot_entry_opacity(name: &str) -> f32 {
    if name.starts_with('.') {
        FILE_TREE_HIDDEN_OPACITY
    } else {
        1.0
    }
}

fn refresh_available_without_ime(
    model: &FilesModel,
    scope: &FilesScope,
    key: &TreeProjectionKey,
) -> bool {
    model.connected()
        && model.request() == scope.request
        && model.selected() == Some(&scope.workspace)
        && model.files().scope.as_ref() == Some(scope)
        && model.files().tree.as_ref().is_some_and(|root| {
            &root.key == key && matches!(root.kind, TreeProjectionKind::Directory)
        })
}

fn refresh_available(model: &FilesModel, scope: &FilesScope, key: &TreeProjectionKey) -> bool {
    refresh_available_without_ime(model, scope, key) && !model.files_composing()
}

#[cfg(test)]
mod tests;
