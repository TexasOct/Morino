//! PaneHeader-free file content; retained native input custody stays in `editor`.
use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, typography};
use octarium_ui_syntax::service::SyntaxService;

use super::{
    CompositionPin, Current, DocumentLineJump, DocumentView, Editor, EditorAction, EditorIntent,
    EditorView, Presentation, PreviewKind, Surface, document_surface, follow_syntax,
    image_mime_for_path, preview_for, retained_document_surface,
};

/// Presentation only. The canonical workspace/file identity remains in the actor.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileTabLabel {
    pub name: String,
    pub directory: String,
    pub dirty: bool,
}

/// Follow the active retained document without exposing its mutable editor state.
/// `current` is sampled untracked once per frame.
pub fn editor_tab_label(current: Current) -> Memo<Option<FileTabLabel>> {
    let label = signal(None);
    let last = std::rc::Rc::new(std::cell::RefCell::new(None::<Option<(Editor, u64)>>));
    let refresh = move || {
        let editor = current();
        let key = editor.as_ref().map(|e| (e.clone(), e.view_version()));
        if last.borrow().as_ref() == Some(&key) {
            return;
        }
        *last.borrow_mut() = Some(key);
        let next = editor.and_then(|editor| file_tab_label(&editor.view()));
        if label.get_untracked() != next {
            label.set(next);
        }
    };
    refresh();
    set_interval(Duration::from_millis(16), refresh);
    computed(move || label.get())
}

pub fn file_tab_label(snapshot: &EditorView) -> Option<FileTabLabel> {
    let document = snapshot
        .documents
        .iter()
        .find(|document| snapshot.active.as_ref() == Some(&document.file))?;
    let path = document.file.as_path();
    Some(FileTabLabel {
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        directory: path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.display().to_string())
            .unwrap_or_default(),
        dirty: document.dirty,
    })
}

/// The body of a file tab, without another card, title, or document-tab strip.
/// The caller owns PaneHeader, visibility and the workspace's composition pin.
pub fn editor_body(
    current: Current,
    syntax: Option<SyntaxService>,
    visible: Memo<bool>,
    composing: Signal<bool>,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let catalog = follow_syntax(syntax);
    let custody = CompositionPin::new(composing);
    let snapshot = signal(EditorView::default());
    let owner = signal(None::<Editor>);
    let last = std::rc::Rc::new(std::cell::RefCell::new(None::<Option<(Editor, u64)>>));
    let refresh = move || {
        let editor = current();
        let key = editor.as_ref().map(|e| (e.clone(), e.view_version()));
        if last.borrow().as_ref() == Some(&key) {
            return;
        }
        *last.borrow_mut() = Some(key);
        let next = editor.as_ref().map(Editor::view).unwrap_or_default();
        if snapshot.get_untracked() != next {
            snapshot.set(next);
        }
        owner.set(editor);
    };
    refresh();
    set_interval(Duration::from_millis(16), refresh);
    super::super::observe_error(move || snapshot.with(|view| view.error.clone()));
    let empty_copy = computed(move || {
        copy.with(|i18n| {
            let mut i18n = i18n.borrow_mut();
            (
                i18n.tr(MessageId::FileEditorEmptyTitle, &[]),
                i18n.tr(MessageId::FileEditorEmptyHint, &[]),
            )
        })
    });
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .style_when(move || !visible.get(), |style| style.hidden())
        .child(when(
            move || snapshot.with(|view| view.documents.is_empty()),
            move || {
                octarium_ui_kit::surface::empty_state(
                    "file-text",
                    move || empty_copy.get().0,
                    move || empty_copy.get().1,
                )
            },
        ))
        .child(each(
            move || snapshot.get().documents,
            |document| {
                (
                    document.workspace.clone(),
                    document.file.clone(),
                    document.incarnation,
                )
            },
            move |row, _| {
                document_surface(row, owner, snapshot, custody.clone(), catalog, copy, true)
            },
        ))
}

/// One retained file tab body mounted inside a Surface tiling container.
#[allow(clippy::too_many_arguments)]
pub fn single_file_body(
    target: (
        Option<octarium_api::WorkspaceKey>,
        Option<octarium_domain::workspace::WorkspaceFileId>,
    ),
    current: Current,
    syntax: Option<SyntaxService>,
    visible: Memo<bool>,
    focused: Memo<bool>,
    composing: Signal<bool>,
    line_jump: Signal<Option<DocumentLineJump>>,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let (target_workspace, target_file) = target;
    let catalog = follow_syntax(syntax);
    let custody = CompositionPin::new(composing);
    let snapshot = signal(EditorView::default());
    let owner = signal(None::<Editor>);
    let editor_ref = component_ref::<nsh_base::editor::Editor>();
    let editor_focused = signal(false);
    let last = std::rc::Rc::new(std::cell::RefCell::new(None::<Option<(Editor, u64)>>));
    let opened_scope =
        std::rc::Rc::new(std::cell::RefCell::new(None::<crate::browser::FilesScope>));
    let refresh_file = target_file.clone();
    let refresh_workspace = target_workspace.clone();
    let refresh = move || {
        let editor = current();
        let key = editor.as_ref().map(|e| (e.clone(), e.view_version()));
        let mut changed = false;
        if last.borrow().as_ref() != Some(&key) {
            *last.borrow_mut() = Some(key);
            let next = editor.as_ref().map(Editor::view).unwrap_or_default();
            if snapshot.get_untracked() != next {
                snapshot.set(next);
            }
            owner.set(editor.clone());
            changed = true;
        }
        if let (Some(editor), Some(file)) = (editor.as_ref(), refresh_file.as_ref()) {
            let view = snapshot.get_untracked();
            if let Some(scope) = view.scope.clone()
                && refresh_workspace
                    .as_ref()
                    .is_none_or(|ws| ws == &scope.workspace)
                && !view.documents.iter().any(|doc| &doc.file == file)
                && opened_scope.borrow().as_ref() != Some(&scope)
            {
                *opened_scope.borrow_mut() = Some(scope.clone());
                let _ = editor.open(scope, file.clone());
            } else if changed && view.scope.is_none() {
                *opened_scope.borrow_mut() = None;
            }
        }
    };
    refresh();
    set_interval(Duration::from_millis(16), refresh);
    let activate_file = target_file.clone();
    effect(move || {
        let active = (visible.get() && focused.get()) || editor_focused.get();
        if !active {
            return;
        }
        let Some(file) = activate_file.as_ref() else {
            return;
        };
        let Some(editor) = owner.get_untracked() else {
            return;
        };
        let view = snapshot.get();
        let Some(scope) = view.scope else {
            return;
        };
        if view.active.as_ref() == Some(file) {
            return;
        }
        if let Some(doc) = view.documents.iter().find(|doc| &doc.file == file) {
            let _ = editor.submit(EditorIntent {
                scope,
                file: file.clone(),
                incarnation: doc.incarnation,
                action: EditorAction::Activate,
            });
        }
    });
    super::super::observe_error(move || snapshot.with(|view| view.error.clone()));
    let empty_copy = computed(move || {
        copy.with(|i18n| {
            let mut i18n = i18n.borrow_mut();
            (
                i18n.tr(MessageId::FileEditorEmptyTitle, &[]),
                i18n.tr(MessageId::FileEditorEmptyHint, &[]),
            )
        })
    });
    let matched = computed(move || {
        let Some(file) = target_file.as_ref() else {
            return Vec::new();
        };
        snapshot
            .get()
            .documents
            .into_iter()
            .filter(|doc| &doc.file == file)
            .collect::<Vec<_>>()
    });
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .child(when(
            move || matched.with(Vec::is_empty),
            move || {
                octarium_ui_kit::surface::empty_state(
                    "file-text",
                    move || empty_copy.get().0,
                    move || empty_copy.get().1,
                )
            },
        ))
        .child(each(
            move || matched.get(),
            |document| {
                (
                    document.workspace.clone(),
                    document.file.clone(),
                    document.incarnation,
                )
            },
            move |row, _| {
                if let Some(target) = octarium_ui_surface::frame::PanelFocus::current() {
                    target.register(
                        || true,
                        move || {
                            let Some(api) = editor_ref.api::<nsh_base::editor::EditorApi>() else {
                                return false;
                            };
                            api.focus();
                            true
                        },
                    );
                }
                retained_document_surface(
                    row,
                    owner,
                    snapshot,
                    custody.clone(),
                    catalog,
                    copy,
                    Presentation {
                        surface: Surface::Modern,
                        focus: Some((editor_ref, editor_focused)),
                        line_jump: Some(line_jump),
                        single: true,
                    },
                )
            },
        ))
}

pub(super) struct Mode {
    pub row: ReadSignal<DocumentView>,
    pub composing: Signal<bool>,
    pub showing_preview: Memo<bool>,
    pub preview_available: Memo<bool>,
    pub preview_open: Signal<bool>,
    pub preview_kind: Signal<PreviewKind>,
    pub detected: Memo<Option<String>>,
    pub copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
}

pub(super) fn mode_bar(
    mode: Mode,
    current: impl Fn() -> bool + Copy + 'static,
    button: impl Fn(UiText, EditorAction) -> nsh_base::ButtonElement + Copy + 'static,
) -> impl IntoElement {
    let Mode {
        row,
        composing,
        showing_preview,
        preview_available,
        preview_open,
        preview_kind,
        detected,
        copy,
    } = mode;
    view()
        .flex_row()
        .items_center()
        .gap(px(dimension::FILE_MODE_GAP))
        .px(px(dimension::FILE_MODE_INSET_X))
        .py(px(dimension::FILE_MODE_INSET_Y))
        .border_b(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        // Metadata yields width before the actions do, keeping one compact
        // header even in a narrow pane. The tab still owns file identity.
        .child(
            text(move || {
                copy.with(|i18n| {
                    let mut i18n = i18n.borrow_mut();
                    let document = row.get();
                    if document.image.is_some() {
                        let kind = image_mime_for_path(document.file.as_path());
                        return format!(
                            "{} · {}",
                            kind,
                            i18n.tr(MessageId::FileSourceReadOnly, &[])
                        );
                    }
                    let language = detected
                        .get()
                        .unwrap_or_else(|| i18n.tr(MessageId::SyntaxPlainText, &[]));
                    let state = if showing_preview.get() {
                        MessageId::FilePreviewReadOnly
                    } else if document.editable {
                        MessageId::FileSourceEditable
                    } else {
                        MessageId::FileSourceReadOnly
                    };
                    format!(
                        "{} · {} · {}",
                        language,
                        i18n.tr(MessageId::FileUtf8, &[]),
                        i18n.tr(state, &[])
                    )
                })
            })
            .modern_type(typography::FILE_FOOTER)
            .text_color(style::color(ColorRole::Quiet))
            .flex_1()
            .min_w(px(0.0))
            .truncate(),
        )
        .child(when(
            move || row.with(|document| document.image.is_none()),
            move || {
                button(UiText::message(MessageId::FileSave), EditorAction::Save)
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(
                                !row.get().dirty || row.get().saving || !current(),
                                1.0,
                            )
                        })
                    })
                    .disabled(move || {
                        composing.get() || !row.get().dirty || row.get().saving || !current()
                    })
            },
        ))
        .child(
            button(
                UiText::message(MessageId::FileCheckDisk),
                EditorAction::CheckDisk,
            )
            .disabled_style(move |s| {
                s.opacity(move || style::availability_opacity(row.get().saving || !current(), 1.0))
            })
            .disabled(move || composing.get() || row.get().saving || !current()),
        )
        .child(when(
            move || !row.get().editable,
            move || {
                button(
                    UiText::message(MessageId::FileRetryOpen),
                    EditorAction::RetryLoad,
                )
                .disabled_style(move |s| {
                    s.opacity(move || {
                        style::availability_opacity(row.get().saving || !current(), 1.0)
                    })
                })
                .disabled(move || composing.get() || row.get().saving || !current())
            },
        ))
        // The rightmost toggle names the mode the press switches to.
        .children([when(
            move || preview_available.get(),
            move || {
                let toggle = move |icon: &'static str, target: MessageId| {
                    octarium_ui_kit::button::icon_button(
                        octarium_ui_kit::button::ButtonTone::Ghost,
                        octarium_ui_kit::button::ButtonSize::Default,
                        icon,
                    )
                    .accessibility_label(move || {
                        Some(copy.with(|i18n| i18n.borrow_mut().tr(target, &[])).into())
                    })
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(!current(), 1.0))
                    })
                    .disabled(move || composing.get() || !current())
                    .on_press(move || {
                        if preview_available.get_untracked()
                            && !composing.get_untracked()
                            && current()
                        {
                            let open = !showing_preview.get_untracked();
                            if open {
                                preview_kind.set(preview_for(
                                    row.get().file.as_path(),
                                    detected.get().is_some(),
                                ));
                            }
                            preview_open.set(open);
                        }
                    })
                };
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(dimension::FILE_MODE_GAP))
                    .child(when(
                        move || showing_preview.get(),
                        move || toggle("code", MessageId::FileShowSource),
                    ))
                    .child(when(
                        move || !showing_preview.get(),
                        move || toggle("eye", MessageId::FileShowPreview),
                    ))
            },
        )])
}
