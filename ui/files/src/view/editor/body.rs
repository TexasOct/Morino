//! PaneHeader-free file content; retained native input custody stays in `editor`.
use std::{cell::{Cell, RefCell}, rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, dimension, motion, space, typography,
};
use octarium_ui_syntax::service::SyntaxService;

const FILE_HEADER_METADATA_BREAKPOINT: f32 = 540.0;
const FILE_HEADER_METADATA_MAX_WIDTH: f32 = 240.0;

/// Shared reactive state connecting a file pane's native header badge and editor body.
#[derive(Clone)]
pub struct FileHeaderState {
    pub width: Signal<f32>,
    pub metadata: Signal<String>,
    pub has_document: Signal<bool>,
    pub is_image: Signal<bool>,
    pub editable: Signal<bool>,
    pub dirty: Signal<bool>,
    pub saving: Signal<bool>,
    pub save_completions: Signal<u64>,
    pub current: Signal<bool>,
    pub preview_available: Signal<bool>,
    pub showing_preview: Signal<bool>,
    pub composing: Signal<bool>,
    pub copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    pub on_action: Rc<RefCell<Option<Rc<dyn Fn(EditorAction)>>>>,
    pub on_toggle_preview: Rc<RefCell<Option<Rc<dyn Fn()>>>>,
}

impl FileHeaderState {
    pub fn new(
        composing: Signal<bool>,
        copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    ) -> Self {
        Self {
            width: signal(0.0),
            metadata: signal(String::new()),
            has_document: signal(false),
            is_image: signal(false),
            editable: signal(false),
            dirty: signal(false),
            saving: signal(false),
            save_completions: signal(0),
            current: signal(false),
            preview_available: signal(false),
            showing_preview: signal(false),
            composing,
            copy,
            on_action: Rc::default(),
            on_toggle_preview: Rc::default(),
        }
    }

    pub(super) fn clear(&self) {
        self.has_document.try_set(false);
        self.metadata.try_set(String::new());
        self.is_image.try_set(false);
        self.editable.try_set(false);
        self.dirty.try_set(false);
        self.saving.try_set(false);
        self.save_completions.try_set(0);
        self.current.try_set(false);
        self.preview_available.try_set(false);
        self.showing_preview.try_set(false);
        *self.on_action.borrow_mut() = None;
        *self.on_toggle_preview.borrow_mut() = None;
    }

    pub(super) fn dispatch(&self, action: EditorAction) {
        let handler = self.on_action.borrow().clone();
        if let Some(handler) = handler {
            handler(action);
        }
    }

    pub fn request_save(&self) {
        if self.has_document.get_untracked()
            && !self.is_image.get_untracked()
            && !self.composing.get_untracked()
            && self.editable.get_untracked()
            && self.dirty.get_untracked()
            && !self.saving.get_untracked()
            && self.current.get_untracked()
        {
            self.dispatch(EditorAction::Save);
        }
    }

    pub(super) fn toggle_preview(&self) {
        let handler = self.on_toggle_preview.borrow().clone();
        if let Some(handler) = handler {
            handler();
        }
    }

    fn show_metadata(&self) -> bool {
        let width = self.width.get();
        width == 0.0 || width >= FILE_HEADER_METADATA_BREAKPOINT
    }

    pub fn view(&self) -> AnyElement {
        let state = self.clone();
        let copy = self.copy;
        let composing = self.composing;
        let header_icon = move |icon: &'static str, label: MessageId| {
            octarium_ui_kit::button::icon_button(
                octarium_ui_kit::button::ButtonTone::Ghost,
                octarium_ui_kit::button::ButtonSize::Compact,
                icon,
            )
            .h(px(dimension::GIT_FIELD_HEIGHT))
            .accessibility_label(move || {
                Some(copy.with(|i18n| i18n.borrow_mut().tr(label, &[])).into())
            })
        };
        when(
            move || state.has_document.get(),
            move || {
                let meta_state = state.clone();
                let save_state = state.clone();
                let check_state = state.clone();
                let retry_state = state.clone();
                let save_press = state.clone();
                let check_press = state.clone();
                let retry_press = state.clone();
                let toggle_source = state.clone();
                let toggle_preview = state.clone();
                let is_image = state.is_image;
                let editable = state.editable;
                let preview_available = state.preview_available;
                let showing_preview = state.showing_preview;
                view()
                    .test_id("file-header-badge")
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(space::XXS))
                    .h(px(dimension::PANE_HEADER))
                    .child(when(
                        {
                            let show = meta_state.clone();
                            move || show.show_metadata()
                        },
                        move || {
                            let meta = meta_state.metadata;
                            text(move || meta.get())
                                .modern_type(typography::FILE_FOOTER)
                                .text_color(style::color(ColorRole::Quiet))
                                .max_w(px(FILE_HEADER_METADATA_MAX_WIDTH))
                                .pr(px(space::XS))
                                .truncate()
                        },
                    ))
                    .child(when(
                        move || !is_image.get(),
                        {
                            let save_state = save_state.clone();
                            let save_press = save_press.clone();
                            move || {
                                let disabled_check = save_state.clone();
                                let style_check = save_state.clone();
                                let effect_state = save_state.clone();
                                let press = save_press.clone();
                                let saved_flash = signal(false);
                                let last_saved = Cell::new(
                                    save_state.save_completions.get_untracked(),
                                );
                                let reset_task: Rc<
                                    RefCell<Option<nsh_core::element::Spawned<()>>>,
                                > = Rc::new(RefCell::new(None));
                                let cleanup_task = Rc::clone(&reset_task);
                                cleanup(move || {
                                    if let Some(handle) = cleanup_task.borrow_mut().take() {
                                        handle.cancel();
                                    }
                                });
                                let effect_task = Rc::clone(&reset_task);
                                effect(move || {
                                    let completions = effect_state.save_completions.get();
                                    let dirty = effect_state.dirty.get();
                                    if completions != last_saved.get() {
                                        last_saved.set(completions);
                                        if completions > 0 {
                                            saved_flash.set(true);
                                            if let Some(handle) = effect_task.borrow_mut().take() {
                                                handle.cancel();
                                            }
                                            *effect_task.borrow_mut() = Some(spawn(async move {
                                                nsh_core::element::timer(
                                                    Duration::from_millis(1400),
                                                )
                                                .await;
                                                let _ = saved_flash.try_set(false);
                                            }));
                                        }
                                    } else if dirty && saved_flash.get_untracked() {
                                        if let Some(handle) = effect_task.borrow_mut().take() {
                                            handle.cancel();
                                        }
                                        saved_flash.set(false);
                                    }
                                });
                                let icon_size = dimension::COMPACT_ICON;
                                let mobile_icon_size = dimension::MOBILE_ICON_MD;
                                let glyphs = view()
                                    .relative()
                                    .w(px(icon_size))
                                    .h(px(icon_size))
                                    .style_when(style::is_touch_layout, move |s| {
                                        s.w(px(mobile_icon_size)).h(px(mobile_icon_size))
                                    })
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        style::adaptive_icon("save", icon_size, mobile_icon_size)
                                            .opacity(move || {
                                                if saved_flash.get() { 0.0_f32 } else { 1.0_f32 }
                                            })
                                            .scale(move || {
                                                if saved_flash.get() { 0.6_f32 } else { 1.0_f32 }
                                            })
                                            .style_when(
                                                || !reduce_motion(),
                                                |s| {
                                                    s.transition()
                                                        .duration(motion::FAST_MS)
                                                        .ease_out()
                                                },
                                            ),
                                    )
                                    .child(
                                        style::adaptive_icon("check", icon_size, mobile_icon_size)
                                            .absolute()
                                            .inset(px(0.0))
                                            .text_color(style::color(ColorRole::Success))
                                            .opacity(move || {
                                                if saved_flash.get() { 1.0_f32 } else { 0.0_f32 }
                                            })
                                            .scale(move || {
                                                if saved_flash.get() { 1.0_f32 } else { 0.6_f32 }
                                            })
                                            .style_when(
                                                || !reduce_motion(),
                                                |s| {
                                                    s.transition()
                                                        .duration(motion::FAST_MS)
                                                        .ease_out()
                                                },
                                            ),
                                    );
                                let hint_content = view()
                                    .w_full()
                                    .h_full()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(octarium_ui_kit::menu::tooltip(move || {
                                        copy.with(|i18n| {
                                            i18n.borrow_mut().tr(
                                                if saved_flash.get() {
                                                    MessageId::FileStatusSaved
                                                } else {
                                                    MessageId::FileSave
                                                },
                                                &[],
                                            )
                                        })
                                    }))
                                    .child(glyphs);
                                octarium_ui_kit::button::button(
                                    octarium_ui_kit::button::ButtonTone::Ghost,
                                    octarium_ui_kit::button::ButtonSize::Compact,
                                )
                                .test_id("file-save-button")
                                .px(px(0.0))
                                .w(px(dimension::GIT_FIELD_HEIGHT))
                                .h(px(dimension::GIT_FIELD_HEIGHT))
                                .style_when(style::is_touch_layout, |s| {
                                    s.w(|| px(style::mobile_touch_target()))
                                        .h(|| px(style::mobile_touch_target()))
                                })
                                .accessibility_label(move || {
                                    Some(
                                        copy.with(|i18n| {
                                            i18n.borrow_mut().tr(
                                                if saved_flash.get() {
                                                    MessageId::FileStatusSaved
                                                } else {
                                                    MessageId::FileSave
                                                },
                                                &[],
                                            )
                                        })
                                        .into(),
                                    )
                                })
                                .disabled_style(move |s| {
                                    s.opacity(move || {
                                        if saved_flash.get() {
                                            1.0_f32
                                        } else {
                                            style::availability_opacity(
                                                !style_check.dirty.get()
                                                    || style_check.saving.get()
                                                    || !style_check.current.get(),
                                                1.0,
                                            )
                                        }
                                    })
                                })
                                .disabled(move || {
                                    composing.get()
                                        || !disabled_check.dirty.get()
                                        || disabled_check.saving.get()
                                        || !disabled_check.current.get()
                                })
                                .on_press(move || press.dispatch(EditorAction::Save))
                                .child(hint_content)
                            }
                        },
                    ))
                    .child({
                        let disabled_check = check_state.clone();
                        let style_check = check_state;
                        header_icon("refresh-cw", MessageId::FileCheckDisk)
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(
                                        style_check.saving.get() || !style_check.current.get(),
                                        1.0,
                                    )
                                })
                            })
                            .disabled(move || {
                                composing.get()
                                    || disabled_check.saving.get()
                                    || !disabled_check.current.get()
                            })
                            .on_press(move || check_press.dispatch(EditorAction::CheckDisk))
                    })
                    .child(when(
                        move || !editable.get(),
                        {
                            let retry_state = retry_state.clone();
                            let retry_press = retry_press.clone();
                            move || {
                                let disabled_check = retry_state.clone();
                                let style_check = retry_state.clone();
                                let press = retry_press.clone();
                                header_icon("refresh-cw", MessageId::FileRetryOpen)
                                    .disabled_style(move |s| {
                                        s.opacity(move || {
                                            style::availability_opacity(
                                                style_check.saving.get()
                                                    || !style_check.current.get(),
                                                1.0,
                                            )
                                        })
                                    })
                                    .disabled(move || {
                                        composing.get()
                                            || disabled_check.saving.get()
                                            || !disabled_check.current.get()
                                    })
                                    .on_press(move || press.dispatch(EditorAction::RetryLoad))
                            }
                        },
                    ))
                    .child(when(
                        move || preview_available.get(),
                        {
                            let toggle_source = toggle_source.clone();
                            let toggle_preview = toggle_preview.clone();
                            move || {
                                let source_press = toggle_source.clone();
                                let source_disabled = toggle_source.clone();
                                let source_style = toggle_source.clone();
                                let preview_press = toggle_preview.clone();
                                let preview_disabled = toggle_preview.clone();
                                let preview_style = toggle_preview.clone();
                                view()
                                    .flex_row()
                                    .flex_none()
                                    .items_center()
                                    .child(when(
                                        move || showing_preview.get(),
                                        move || {
                                            let press = source_press.clone();
                                            let disabled_check = source_disabled.clone();
                                            let style_check = source_style.clone();
                                            header_icon("code", MessageId::FileShowSource)
                                                .disabled_style(move |st| {
                                                    st.opacity(move || {
                                                        style::availability_opacity(
                                                            !style_check.current.get(),
                                                            1.0,
                                                        )
                                                    })
                                                })
                                                .disabled(move || {
                                                    composing.get() || !disabled_check.current.get()
                                                })
                                                .on_press(move || press.toggle_preview())
                                        },
                                    ))
                                    .child(when(
                                        move || !showing_preview.get(),
                                        move || {
                                            let press = preview_press.clone();
                                            let disabled_check = preview_disabled.clone();
                                            let style_check = preview_style.clone();
                                            header_icon("eye", MessageId::FileShowPreview)
                                                .disabled_style(move |st| {
                                                    st.opacity(move || {
                                                        style::availability_opacity(
                                                            !style_check.current.get(),
                                                            1.0,
                                                        )
                                                    })
                                                })
                                                .disabled(move || {
                                                    composing.get() || !disabled_check.current.get()
                                                })
                                                .on_press(move || press.toggle_preview())
                                        },
                                    ))
                            }
                        },
                    ))
            },
        )
        .into_element()
    }
}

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
    header: Option<FileHeaderState>,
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
    let layout_header = header.clone();
    let child_header = header;
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .on_layout(move |bounds: &Bounds<Points>| {
            if let Some(header) = &layout_header {
                header.width.set(bounds.size.width.0);
            }
        })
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
                        header: child_header.clone(),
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

pub(super) fn format_mode_metadata(
    document: &DocumentView,
    detected: Option<&str>,
    showing_preview: bool,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> String {
    copy.with(|i18n| {
        let mut i18n = i18n.borrow_mut();
        if document.image.is_some() {
            let kind = image_mime_for_path(document.file.as_path());
            return format!(
                "{} · {}",
                kind,
                i18n.tr(MessageId::FileSourceReadOnly, &[])
            );
        }
        let language = detected
            .map(str::to_owned)
            .unwrap_or_else(|| i18n.tr(MessageId::SyntaxPlainText, &[]));
        if showing_preview {
            return format!("{} · {}", language, i18n.tr(MessageId::FileUtf8, &[]));
        }
        let state = if document.editable {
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
        .border_color(style::line_border())
        // Metadata yields width before the actions do, keeping one compact
        // header even in a narrow pane. The tab still owns file identity.
        .child(
            text(move || {
                let document = row.get();
                let language = detected.get();
                format_mode_metadata(&document, language.as_deref(), showing_preview.get(), copy)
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
