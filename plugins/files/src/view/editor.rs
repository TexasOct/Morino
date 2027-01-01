//! Workspace-level text editor. Buffers belong to [`crate::editor`] and are
//! keyed independently of sessions. Native input state only bridges pending edits.

use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    time::Duration,
};

use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone},
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};
use morino_ui_text::{
    image::{ImageLabels, ImageRequest},
    selection_shape::{
        SelectionRect, SelectionShapeConfig, SmoothSelectionAnimator, build_selection_outlines,
        paint_selection_outlines,
    },
};
use nsh_base::{
    ButtonElement,
    editor::{
        EditorApi, EditorEvent, EditorPosition, EditorRange, EditorSelection, EditorStyles, editor,
    },
};
use nsh_core::element::{Style, StyleRefinement};

use crate::{
    editor::{DocumentView, Editor, EditorAction, EditorIntent, EditorView},
    style::dimension::{FILE_MODE_INSET_X, FILE_SOURCE_END, FILE_SOURCE_INSET_Y},
    surface::FileViewerStateService,
};
#[cfg(test)]
mod tests;

use morino_ui_syntax::service::{CatalogRead, CatalogSnapshot, SyntaxService};
use nsh_core::prelude::*;

mod body;
mod dock;
mod hosts;
mod state;
pub use dock::FileDock;
mod preview;
pub use body::{
    FileHeaderState, FileTabLabel, editor_body, editor_tab_label, file_tab_label, single_file_body,
};
use hosts::HostedDocument;
pub use hosts::{
    DocumentHost, DocumentKey, DocumentLineJump, DocumentScope, RetainedEditors, document_hosts,
};
use morino_ui_core::store::{FileViewMode, ScrollOffset};
use preview::PreviewKind;

/// The resolved editor monospace font-family stack injected by the surface host.
#[derive(Clone, Copy)]
pub(crate) struct EditorFontFamily(pub Memo<String>);

/// The retained editor of the workspace the App currently shows, if any.
pub type Current = Rc<dyn Fn() -> Option<Editor>>;

/// Follow the service's accepted catalog. Only a changed grammar generation
/// re-registers NSH's highlighters and republishes the catalog, so a theme- or
/// diagnostics-only adoption never resets live highlighting. A pending or
/// unavailable catalog leaves the last accepted one in place.
fn follow_syntax(syntax: Option<SyntaxService>) -> Signal<Option<CatalogSnapshot>> {
    let catalog = signal_with(None::<CatalogSnapshot>, SignalEquals::Never);
    let Some(syntax) = syntax else {
        return catalog;
    };
    let registered = Rc::new(Cell::new(None));
    let poll_registered = registered.clone();
    let poll = Rc::new(move || {
        let CatalogRead::Ready(next) = syntax.catalog_state() else {
            return;
        };
        if poll_registered.get() == Some(next.generation()) {
            return;
        }
        poll_registered.set(Some(morino_ui_syntax::editor::register(
            &syntax,
            &next,
            poll_registered.get(),
        )));
        catalog.set(Some(next));
    });
    poll();
    let task_poll = poll.clone();
    let task_registered = registered;
    let task = spawn(async move {
        loop {
            let delay = if task_registered.get().is_none() {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(2000)
            };
            nsh_core::element::timer(delay).await;
            task_poll();
        }
    });
    cleanup(move || task.cancel());
    catalog
}

/// The display name of the language the accepted grammars detect for this
/// path and first line; `None` for plain text.
fn language(catalog: &CatalogSnapshot, path: &Path, text: &str) -> Option<String> {
    let id = catalog.detect(path, text.lines().next().unwrap_or_default());
    catalog
        .languages()
        .iter()
        .find(|language| language.id == id && language.id != "text.plain")
        .map(|language| language.name.clone())
}

type Dispatch = Rc<dyn Fn(DocumentView, EditorAction)>;
fn dispatch(
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    composing: Signal<bool>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    surface: Surface,
) -> Dispatch {
    Rc::new(move |document, action| {
        if composing.get_untracked() {
            return;
        }
        if let Surface::Independent(binding, _) = surface {
            if let Err(error) = untracked(|| binding.with(|host| host.submit(action))) {
                snapshot.update(|view| view.error = Some(error));
            }
            return;
        }
        let Some(scope) = snapshot
            .get_untracked()
            .scope
            .filter(|scope| scope.workspace == document.workspace)
            .filter(|_| {
                snapshot.with_untracked(|view| view.active.as_ref() == Some(&document.file))
            })
        else {
            return;
        };
        let result = owner
            .get_untracked()
            .filter(|owner| owner.workspace() == &document.workspace)
            .ok_or_else(|| {
                copy.with(|i18n| {
                    i18n.borrow_mut()
                        .tr(MessageId::ShellWorkspaceUnavailable, &[])
                })
            })
            .and_then(|owner| {
                owner.submit(EditorIntent {
                    scope,
                    file: document.file,
                    incarnation: document.incarnation,
                    action,
                })
            });
        if let Err(error) = result {
            snapshot.update(|view| view.error = Some(error));
        }
    })
}
#[cfg(test)]
fn document_panel(
    row: ReadSignal<DocumentView>,
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    composing: Signal<bool>,
    catalog: Signal<Option<CatalogSnapshot>>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
) -> impl IntoElement {
    document_surface(
        row,
        owner,
        snapshot,
        CompositionPin::new(composing),
        catalog,
        copy,
        false,
    )
}

/// Non-reactive custody of the document's composition signal across reactive
/// child disposal.
#[derive(Clone)]
struct CompositionPin {
    signal: Signal<bool>,
}
impl CompositionPin {
    fn new(signal: Signal<bool>) -> Self {
        Self { signal }
    }
}

#[derive(Clone, Copy)]
enum Surface {
    Legacy,
    Modern,
    Independent(Stored<HostedDocument>, Signal<bool>),
}

#[derive(Clone)]
struct Presentation {
    surface: Surface,
    focus: Option<(ComponentRef<nsh_base::editor::Editor>, Signal<bool>)>,
    line_jump: Option<Signal<Option<DocumentLineJump>>>,
    single: bool,
    header: Option<FileHeaderState>,
}

fn document_surface(
    row: ReadSignal<DocumentView>,
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    custody: CompositionPin,
    catalog: Signal<Option<CatalogSnapshot>>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    modern: bool,
) -> impl IntoElement {
    retained_document_surface(
        row,
        owner,
        snapshot,
        custody,
        catalog,
        copy,
        Presentation {
            surface: if modern {
                Surface::Modern
            } else {
                Surface::Legacy
            },
            focus: None,
            line_jump: None,
            single: false,
            header: None,
        },
    )
}

fn retained_document_surface(
    row: ReadSignal<DocumentView>,
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    custody: CompositionPin,
    catalog: Signal<Option<CatalogSnapshot>>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    presentation: Presentation,
) -> impl IntoElement {
    let retry = dispatch(owner, snapshot, custody.signal, copy, presentation.surface);
    let independent = matches!(presentation.surface, Surface::Independent(..));
    let single = presentation.single;
    let may_retry_without_ime = move || {
        let document = row.get();
        let visible = match presentation.surface {
            Surface::Independent(binding, _) => binding.with(|host| host.is_active()),
            _ => snapshot.with(|view| view.active.as_ref() == Some(&document.file)),
        };
        !document.loaded && !document.loading && visible
    };
    let may_retry = move || may_retry_without_ime() && !custody.signal.get();
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .style_when(
            move || {
                !independent
                    && !single
                    && snapshot.with(|view| view.active.as_ref() != Some(&row.get().file))
            },
            |style| style.hidden(),
        )
        .child(
            when(move || row.with(|document| document.loaded), {
                let custody = custody.clone();
                move || {
                    loaded_document_surface(
                        row,
                        owner,
                        snapshot,
                        custody.clone(),
                        catalog,
                        copy,
                        presentation.clone(),
                    )
                }
            })
            .otherwise(move || {
                let retry = retry.clone();
                view()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .items_center()
                    .justify_center()
                    .gap(px(space::SM))
                    .p(px(space::LG))
                    .child(
                        text(move || {
                            let message = row.with(|document| {
                                if document.loading {
                                    crate::i18n::FilesMessage::FileLoading
                                } else if document.deleted {
                                    crate::i18n::FilesMessage::FileOpenMissing
                                } else {
                                    crate::i18n::FilesMessage::FileOpenFailed
                                }
                            });
                            copy.with(|i18n| i18n.borrow_mut().tr_ref(message, &[]))
                        })
                        .modern_type(typography::HEADING)
                        .text_color(style::color(ColorRole::Text))
                        .text_center(),
                    )
                    .child(when(
                        move || row.with(|document| !document.loading),
                        move || {
                            let retry = retry.clone();
                            let label = move || {
                                copy.with(|i18n| {
                                    i18n.borrow_mut()
                                        .tr_ref(crate::i18n::FilesMessage::FileRetryOpen, &[])
                                })
                            };
                            ui_kit::button::labeled_button(
                                ButtonTone::Secondary,
                                ButtonSize::Default,
                                "refresh-cw",
                            )
                            .accessibility_label(move || Some(label().into()))
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(!may_retry_without_ime(), 1.0)
                                })
                            })
                            .disabled(move || !may_retry())
                            .on_press(move || {
                                if untracked(may_retry)
                                    && (independent || document_admitted(row, owner))
                                {
                                    retry(row.get_untracked(), EditorAction::RetryLoad);
                                }
                            })
                            .child(text(label))
                        },
                    ))
            }),
        )
}

// Presentation may belong to another pane, but editor actions still require
// the actor's exact current activation, not a queued command.
fn document_admitted(row: ReadSignal<DocumentView>, owner: Signal<Option<Editor>>) -> bool {
    let document = row.get_untracked();
    owner.get_untracked().is_some_and(|editor| {
        let view = editor.view();
        view.active.as_ref() == Some(&document.file)
            && view
                .scope
                .as_ref()
                .is_some_and(|scope| scope.workspace == document.workspace)
            && view.documents.iter().any(|known| {
                known.file == document.file && known.incarnation == document.incarnation
            })
    })
}

fn loaded_document_surface(
    row: ReadSignal<DocumentView>,
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    custody: CompositionPin,
    catalog: Signal<Option<CatalogSnapshot>>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    presentation: Presentation,
) -> AnyElement {
    if row.with_untracked(|document| document.image.is_some()) {
        return image_document_surface(row, owner, snapshot, custody, copy, presentation);
    }
    let Presentation {
        surface,
        focus,
        line_jump,
        single: _,
        header,
    } = presentation;
    let editor_ref = focus.map(|(reference, _)| reference);
    let focused = focus.map(|(_, focused)| focused);
    let modern = !matches!(surface, Surface::Legacy);
    let independent = matches!(surface, Surface::Independent(..));
    let composing = custody.signal;
    let local = signal(row.get_untracked().text);
    let detected = computed(move || {
        catalog.with(|catalog| {
            let catalog = catalog.as_ref()?;
            local.with(|text| language(catalog, row.get().file.as_path(), text))
        })
    });
    let file_type = style::file_type(typography::CODE);
    let editor_font = use_context::<EditorFontFamily>().map(|f| f.0);
    let pending = signal(None::<u64>);
    if let Surface::Independent(_, retained) = surface {
        effect(move || {
            let pending = pending.get().is_some();
            untracked(|| retained.try_set(pending));
        });
    }
    let error = signal(None::<UiText>);
    super::observe_error(move || {
        error
            .get()
            .map(|error| copy.with(|i18n| i18n.borrow_mut().render(&error)))
            .or_else(|| row.get().error)
    });
    let view_store = use_context::<FileViewerStateService>().map(|service| service.0.clone());
    let (view_workspace, view_file) =
        row.with_untracked(|document| (document.workspace.clone(), document.file.clone()));
    let view_state = state::ViewState::load(view_store, view_workspace, view_file);
    if view_state.persisted() {
        let flush = view_state.clone();
        cleanup(move || flush.flush_if_dirty());
        let tick = view_state.clone();
        set_interval(Duration::from_millis(200), move || tick.flush_if_dirty());
    }
    let initial_view = view_state.snapshot();
    let preview_open = signal(
        initial_view.mode == FileViewMode::Preview
            && preview_for(row.get_untracked().file.as_path(), false) == PreviewKind::Markdown,
    );
    let preview_kind = signal(if initial_view.mode == FileViewMode::Preview {
        preview_for(row.get_untracked().file.as_path(), false)
    } else {
        PreviewKind::Plain
    });
    let preview_available =
        computed(move || preview_for(row.get().file.as_path(), false) == PreviewKind::Markdown);
    // Visibility is style-only: the native input and pending EditAck bridge
    // keep their owner, native selection and local text through preview changes.
    // Grammar detection is not permission to offer a second code editor.
    let showing_preview =
        computed(move || preview_available.get() && preview_open.get() && !composing.get());
    let mode_state = view_state.clone();
    effect(move || {
        mode_state.set_mode(if preview_open.get() {
            FileViewMode::Preview
        } else {
            FileViewMode::Source
        });
    });
    let current = move || match surface {
        Surface::Independent(binding, _) => binding.with(|host| host.is_active()),
        _ => snapshot.with(|view| {
            view.active.as_ref() == Some(&row.get().file)
                && view
                    .scope
                    .as_ref()
                    .is_some_and(|scope| scope.workspace == row.get().workspace)
        }),
    };
    effect(move || {
        let document = row.get();
        if !composing.get()
            && pending
                .get_untracked()
                .is_none_or(|version| document.edit_version >= version)
        {
            untracked(|| pending.set(None));
            if local.get_untracked() != document.text {
                untracked(|| local.set(document.text.clone()));
            }
        }
    });
    let source_laid_out = signal(false);
    let line_jump_handled = Rc::new(Cell::new(false));
    if let (Some(request), Some(reference)) = (line_jump, editor_ref) {
        let handled = line_jump_handled.clone();
        effect(move || {
            let Some(jump) = request.get() else { return };
            if !owner.with(|owner| owner.as_ref() == Some(&jump.editor))
                || !row.with(|document| DocumentKey::of(document) == jump.key)
                || !snapshot.with(|view| view.scope.as_ref() == Some(&jump.scope))
                || !current()
                || composing.get()
            {
                return;
            }
            // Track layout even while closing the preview, so its next layout can
            // complete the jump once the native editor has a viewport.
            let laid_out = source_laid_out.get();
            if preview_open.get() {
                untracked(|| preview_open.set(false));
            }
            if !laid_out {
                return;
            }
            let Some(api) = reference.api::<EditorApi>() else {
                return;
            };
            // NSH takes a zero-based line and rejects locations past EOF.
            let last = api.offset_to_position(u32::MAX).line;
            let line = u32::try_from(jump.line.saturating_sub(1)).unwrap_or(u32::MAX);
            untracked(|| request.set(None));
            handled.set(true);
            api.go_to_line(line.min(last));
        });
    }
    let source_ready = Rc::new(Cell::new(false));
    if let Some(reference) = editor_ref {
        let restore_state = view_state.clone();
        let restore_started = Rc::new(Cell::new(false));
        let ready = source_ready.clone();
        let handled = line_jump_handled.clone();
        effect(move || {
            if !source_laid_out.get() || restore_started.replace(true) {
                return;
            }
            let saved = restore_state.source_scroll();
            let handled = handled.clone();
            let ready = ready.clone();
            after_answer(move || {
                if !handled.get()
                    && (saved.x != 0.0 || saved.y != 0.0)
                    && let Some(api) = reference.api::<EditorApi>()
                {
                    api.set_scroll_offset(point(px(saved.x), px(saved.y)));
                }
                ready.set(true);
            });
        });
    } else {
        source_ready.set(true);
    }
    let button = move |label: UiText, intent| {
        document_action_button(
            row,
            owner,
            snapshot,
            composing,
            copy,
            surface,
            current,
            label,
            intent,
            text_action_icon(intent),
            true,
        )
    };
    // The modern bar speaks in icons: the label stays as the accessible name.
    let icon = move |label: UiText, intent| {
        document_action_button(
            row,
            owner,
            snapshot,
            composing,
            copy,
            surface,
            current,
            label,
            intent,
            text_action_icon(intent),
            false,
        )
    };
    let has_header = header.is_some();
    if let Some(header) = header.clone() {
        let action_dispatch = dispatch(owner, snapshot, composing, copy, surface);
        *header.on_action.borrow_mut() = Some(Rc::new(move |intent| {
            action_dispatch(row.get_untracked(), intent);
        }));
        *header.on_toggle_preview.borrow_mut() = Some(Rc::new(move || {
            if preview_available.get_untracked() && !composing.get_untracked() && current() {
                let open = !showing_preview.get_untracked();
                if open {
                    preview_kind.set(preview_for(
                        row.get_untracked().file.as_path(),
                        detected.get_untracked().is_some(),
                    ));
                }
                preview_open.set(open);
            }
        }));
        let sync_header = header.clone();
        effect(move || {
            let document = row.get();
            let language = detected.get();
            let previewing = showing_preview.get();
            let current = current();
            let preview_available = preview_available.get();
            let metadata =
                body::format_mode_metadata(&document, language.as_deref(), previewing, copy);
            untracked(|| {
                let _ = sync_header.metadata.try_set(metadata);
                let _ = sync_header.is_image.try_set(false);
                let _ = sync_header.editable.try_set(document.editable);
                let _ = sync_header.dirty.try_set(document.dirty);
                let _ = sync_header.saving.try_set(document.saving);
                let _ = sync_header
                    .save_completions
                    .try_set(document.save_completions);
                let _ = sync_header.current.try_set(current);
                let _ = sync_header.preview_available.try_set(preview_available);
                let _ = sync_header.showing_preview.try_set(previewing);
                let _ = sync_header.has_document.try_set(true);
            });
        });
        cleanup(move || header.clear());
    }
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(if modern { 0.0 } else { space::XS }))
        .children((!modern).then(|| {
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(space::SM))
                .pb(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .child(style::icon("file-text"))
                        .child(
                            text(move || {
                                row.get()
                                    .file
                                    .as_path()
                                    .parent()
                                    .filter(|parent| !parent.as_os_str().is_empty())
                                    .map(|parent| format!("{} /", parent.display()))
                                    .unwrap_or_default()
                            })
                            .modern_secondary(),
                        )
                        .child(
                            text(move || {
                                row.get()
                                    .file
                                    .as_path()
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned()
                            })
                            .modern_type(typography::UI)
                            .text_color(style::color(ColorRole::Text)),
                        )
                        .child(
                            text(move || {
                                copy.with(|i18n| {
                                    i18n.borrow_mut().tr_ref(
                                        status_key(&row.get(), pending.get().is_some()),
                                        &[],
                                    )
                                })
                            })
                            .modern_secondary(),
                        ),
                )
                .child(when(
                    move || preview_available.get(),
                    move || {
                        ui_kit::button::icon_button(ButtonTone::Ghost, ButtonSize::Default, "code")
                            .accessibility_label(move || {
                                Some(
                                    copy.with(|i18n| {
                                        i18n.borrow_mut()
                                            .tr_ref(crate::i18n::FilesMessage::FileShowSource, &[])
                                    })
                                    .into(),
                                )
                            })
                            .selected(move || !showing_preview.get())
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(!current(), 1.0))
                            })
                            .disabled(move || composing.get() || !current())
                            .on_press(move || {
                                if preview_available.get_untracked()
                                    && !composing.get_untracked()
                                    && current()
                                {
                                    preview_open.set(false);
                                }
                            })
                    },
                ))
                .child(when(
                    move || preview_available.get(),
                    move || {
                        ui_kit::button::icon_button(ButtonTone::Ghost, ButtonSize::Default, "eye")
                            .accessibility_label(move || {
                                Some(
                                    copy.with(|i18n| {
                                        i18n.borrow_mut()
                                            .tr_ref(crate::i18n::FilesMessage::FileShowPreview, &[])
                                    })
                                    .into(),
                                )
                            })
                            .selected(move || showing_preview.get())
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(!current(), 1.0))
                            })
                            .disabled(move || composing.get() || !current())
                            .on_press(move || {
                                if preview_available.get_untracked()
                                    && !composing.get_untracked()
                                    && current()
                                {
                                    preview_kind.set(preview_for(
                                        row.get().file.as_path(),
                                        detected.get().is_some(),
                                    ));
                                    preview_open.set(true);
                                }
                            })
                    },
                ))
                .child(
                    button(
                        UiText::from_ref(crate::i18n::FilesMessage::FileSave),
                        EditorAction::Save,
                    )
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
                    }),
                )
                .child(
                    button(
                        UiText::from_ref(crate::i18n::FilesMessage::FileCheckDisk),
                        EditorAction::CheckDisk,
                    )
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(row.get().saving || !current(), 1.0)
                        })
                    })
                    .disabled(move || composing.get() || row.get().saving || !current()),
                )
                .child(
                    button(
                        UiText::from_ref(crate::i18n::FilesMessage::FileRetryOpen),
                        EditorAction::RetryLoad,
                    )
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(
                                row.get().editable || row.get().saving || !current(),
                                1.0,
                            )
                        })
                    })
                    .disabled(move || {
                        composing.get() || row.get().editable || row.get().saving || !current()
                    }),
                )
                .child(
                    button(
                        UiText::from_ref(crate::i18n::FilesMessage::FileClose),
                        EditorAction::Close,
                    )
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(!current(), 1.0))
                    })
                    .disabled(move || composing.get() || !current()),
                )
        }))
        .children((modern && !has_header).then(|| {
            body::mode_bar(
                body::Mode {
                    row,
                    composing,
                    showing_preview,
                    preview_available,
                    preview_open,
                    preview_kind,
                    detected,
                    copy,
                },
                current,
                icon,
            )
        }))
        .child(when(
            move || row.get().conflict,
            move || {
                ui_kit::surface::banner_strip(move || {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::i18n::FilesMessage::FileConflictPrompt, &[])
                    })
                })
                .child(button(
                    UiText::from_ref(crate::i18n::FilesMessage::FileReload),
                    EditorAction::ReloadConflict,
                ))
                .child(button(
                    UiText::from_ref(crate::i18n::FilesMessage::FileOverwrite),
                    EditorAction::OverwriteConflict,
                ))
            },
        ))
        .child(when(
            move || row.get().deleted,
            move || {
                ui_kit::surface::banner_strip(move || {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::i18n::FilesMessage::FileDeletedPrompt, &[])
                    })
                })
                .child(button(
                    UiText::from_ref(crate::i18n::FilesMessage::FileRecreate),
                    EditorAction::Recreate,
                ))
            },
        ))
        .child(when(
            move || row.get().close_requested,
            move || {
                ui_kit::surface::banner_strip(move || {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::i18n::FilesMessage::FileClosePrompt, &[])
                    })
                })
                .child(button(
                    UiText::message(MessageId::WorkspaceCloseSaveAndClose),
                    EditorAction::SaveAndClose,
                ))
                .child(button(
                    UiText::message(MessageId::WorkspaceCloseDiscard),
                    EditorAction::DiscardAndClose,
                ))
                .child(button(
                    UiText::message(MessageId::WorkspaceCloseKeepOpen),
                    EditorAction::CancelClose,
                ))
            },
        ))
        .child({
            let preview_ref = element_ref();
            let generation = Rc::new(Cell::new(0_u64));
            let ready = Rc::new(Cell::new(false));
            let restore_state = view_state.clone();
            let effect_generation = generation.clone();
            let effect_ready = ready.clone();
            let effect_ref = preview_ref;
            effect(move || {
                let next = effect_generation.get().wrapping_add(1);
                effect_generation.set(next);
                if !showing_preview.get() {
                    effect_ready.set(false);
                    return;
                }
                let state = restore_state.clone();
                let ready = effect_ready.clone();
                let reference = effect_ref;
                let generation = effect_generation.clone();
                after_answer(move || {
                    if generation.get() != next {
                        return;
                    }
                    reference.scroll_to(point(px(0.0), px(state.preview_scroll().y)), false);
                    ready.set(true);
                });
            });
            let scroll_state = view_state.clone();
            ui_kit::style::quiet_scroll()
                .element_ref(&preview_ref)
                .on_scroll(move |event: &ScrollEvent| {
                    if ready.get() {
                        scroll_state.set_preview_scroll(ScrollOffset::new(
                            event.offset.x.0,
                            event.offset.y.0,
                        ));
                    }
                })
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .style_when(move || !showing_preview.get(), |style| style.hidden())
                .child(
                    view().items_center().w_full().min_w(px(0.0)).child(
                        view()
                            .w_full()
                            .max_w(px(dimension::READING))
                            .p(px(space::LG))
                            .min_w(px(0.0))
                            .child(when(move || showing_preview.get(), {
                                let base = Rc::new(move || {
                                    row.with(|document| {
                                        document
                                            .file
                                            .as_path()
                                            .parent()
                                            .filter(|parent| !parent.as_os_str().is_empty())
                                            .map(Path::to_path_buf)
                                    })
                                });
                                move || {
                                    preview::preview(local, preview_kind, detected, base.clone())
                                }
                            })),
                    ),
                )
        })
        .child({
            let active_editor_ref =
                editor_ref.unwrap_or_else(component_ref::<nsh_base::editor::Editor>);
            let editor = editor().component_ref(&active_editor_ref);
            let selection_animator = Rc::new(RefCell::new(SmoothSelectionAnimator::default()));
            let selection_paint_rev = signal(0u64);
            let selection_scroll_x = Rc::new(Cell::new(0.0f32));
            let selection_clip_left = Rc::new(Cell::new(0.0f32));
            let selection_viewport = Rc::new(Cell::new(Size::new(px(0.0), px(0.0))));
            let selection_last_tick = Rc::new(Cell::new(std::time::Instant::now()));

            let sync_selection = {
                let animator = selection_animator.clone();
                let scroll_x = selection_scroll_x.clone();
                let clip_left = selection_clip_left.clone();
                let last_tick = selection_last_tick.clone();
                move |animate: bool| {
                    let rects = active_editor_ref
                        .api::<EditorApi>()
                        .map(|api| {
                            if let Some(origin) = api
                                .range_bounds(EditorRange::new(
                                    EditorPosition::new(0, 0),
                                    EditorPosition::new(0, 0),
                                ))
                                .first()
                            {
                                let edge = (origin.bounds.origin.x.0 + scroll_x.get()
                                    - SelectionShapeConfig::EDITOR.pad_x)
                                    .max(0.0);
                                clip_left.set(edge);
                            }
                            let mut out = Vec::new();
                            for sel in api.selections() {
                                if sel.anchor == sel.head {
                                    continue;
                                }
                                let (start, end) = if sel.anchor <= sel.head {
                                    (sel.anchor, sel.head)
                                } else {
                                    (sel.head, sel.anchor)
                                };
                                for b in api.range_bounds(EditorRange::new(start, end)) {
                                    out.push(SelectionRect::from_bounds(b.bounds));
                                }
                            }
                            out
                        })
                        .unwrap_or_default();
                    let animate_now = animate && !reduce_motion();
                    if animate_now {
                        last_tick.set(std::time::Instant::now());
                    }
                    animator.borrow_mut().set_target(rects, animate_now);
                    if let Some(rev) = selection_paint_rev.try_get() {
                        selection_paint_rev.try_set(rev.wrapping_add(1));
                    }
                }
            };

            {
                let animator = selection_animator.clone();
                let last_tick = selection_last_tick.clone();
                let owner = Owner::current();
                set_interval(Duration::from_millis(16), move || {
                    if !owner.is_live() || !animator.borrow().is_animating() {
                        return;
                    }
                    let now = std::time::Instant::now();
                    let dt = now.duration_since(last_tick.get()).as_secs_f32();
                    last_tick.set(now);
                    if animator.borrow_mut().step(dt)
                        && let Some(rev) = selection_paint_rev.try_get()
                    {
                        selection_paint_rev.try_set(rev.wrapping_add(1));
                    }
                });
            }

            let selection_canvas = {
                let animator = selection_animator.clone();
                let clip_left = selection_clip_left.clone();
                let viewport = selection_viewport.clone();
                canvas(move || {
                    selection_paint_rev.get();
                    let rects = animator.borrow().current_rects();
                    let outlines = build_selection_outlines(&rects, SelectionShapeConfig::EDITOR);
                    let fill = style::text_selection_hsla();
                    let vp = viewport.get();
                    let left = clip_left.get();
                    let clip = (vp.width.0 > left && vp.height.0 > 0.0).then(|| {
                        Bounds::new(
                            Point::new(px(left), px(0.0)),
                            Size::new(px((vp.width.0 - left).max(0.0)), vp.height),
                        )
                    });
                    paint_selection_outlines(Painter::new(), &outlines, fill, clip)
                })
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::None)
            };

            let scroll_state = view_state.clone();
            let scroll_ready = source_ready.clone();
            let scroll_sync = sync_selection.clone();
            let scroll_x = selection_scroll_x.clone();
            let select_sync = sync_selection.clone();
            let layout_sync = sync_selection;
            let layout_viewport = selection_viewport;
            let source = editor
                .styles(|| {
                    let mut styles = EditorStyles::default();
                    styles.selection = Some(
                        Style::from(StyleRefinement::default().bg(AdaptiveColor::TRANSPARENT))
                            .into(),
                    );
                    styles
                })
                .on_selection_change(move |_selections: &Vec<EditorSelection>| {
                    select_sync(true);
                })
                .on_scroll(move |event: &EditorEvent| {
                    if !scroll_ready.get() {
                        return;
                    }
                    if let EditorEvent::Scroll(offset, _, _) = event {
                        scroll_x.set(offset.x.0);
                        scroll_state.set_source_scroll(ScrollOffset::new(offset.x.0, offset.y.0));
                        scroll_sync(false);
                    }
                })
                .on_focus(move || {
                    if let Some(focused) = focused {
                        focused.set(true);
                    }
                })
                .on_blur(move || {
                    if let Some(focused) = focused {
                        focused.set(false);
                    }
                })
                .language(move || detected.get().map(SharedString::from))
                .read_only(move || !row.get().editable || independent && !current())
                .default_value(move || SharedString::from(local.get_untracked()))
                .font_family(move || {
                    Some(SharedString::from(
                        editor_font
                            .map(|family| family.get())
                            .unwrap_or_else(|| ui_kit::fonts::DEFAULT_MONO_FONT_STACK.to_owned()),
                    ))
                })
                .font_size(move || px(file_type().size))
                .line_height(move || px(file_type().line_height))
                .accessibility_label(move || {
                    Some(SharedString::from(copy.with(|i18n| {
                        i18n.borrow_mut().render(
                            &UiText::from_ref(crate::i18n::FilesMessage::FileContentsPath)
                                .with_arg("path", UiValue::Text(row.get().file.to_string())),
                        )
                    })))
                })
                .on_change(move |change: &nsh_base::EditorChange| {
                    let text = change.value.to_string();
                    let document = row.get_untracked();
                    let result = if let Surface::Independent(binding, _) = surface {
                        if !document.editable {
                            return;
                        }
                        match untracked(|| binding.with(|host| host.edit(text.clone()))) {
                            Ok(Some(version)) => Ok(version),
                            Ok(None) => return,
                            Err(message) => Err(UiText::verbatim(message)),
                        }
                    } else {
                        owner
                            .get_untracked()
                            .filter(|owner| owner.workspace() == &document.workspace)
                            .ok_or_else(|| UiText::message(MessageId::ShellWorkspaceUnavailable))
                            .and_then(|owner| {
                                owner
                                    .edit(document.file, document.incarnation, text.clone())
                                    .map_err(UiText::verbatim)
                            })
                    };
                    // Never overwrite a user's text with an older worker snapshot.
                    local.set(text);
                    match result {
                        Ok(version) => {
                            pending.set(Some(version));
                            error.set(None);
                        }
                        Err(message) => error.set(Some(message)),
                    }
                })
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .py(px(FILE_SOURCE_INSET_Y))
                .pl(px(FILE_MODE_INSET_X))
                .pr(px(FILE_SOURCE_END));
            view()
                .relative()
                .overflow_hidden()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .style_when(move || showing_preview.get(), |style| style.hidden())
                .on_layout(move |bounds: &Bounds<Points>| {
                    layout_viewport.set(bounds.size);
                    let ready = bounds.size.width.0 > 0.0 && bounds.size.height.0 > 0.0;
                    if ready {
                        // The nested editor receives its viewport layout later in this batch.
                        let layout_sync = layout_sync.clone();
                        after_answer(move || {
                            source_laid_out.set(true);
                            layout_sync(false);
                        });
                    } else {
                        source_laid_out.set(false);
                    }
                })
                .child(selection_canvas)
                .child(source)
        })
        .children((!modern).then(|| {
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(space::SM))
                .py(px(space::SM))
                .child(
                    text(move || detected.get().unwrap_or_default())
                        .modern_secondary()
                        .flex_1(),
                )
                .child(
                    text(move || {
                        copy.with(|i18n| {
                            i18n.borrow_mut()
                                .tr_ref(status_key(&row.get(), pending.get().is_some()), &[])
                        })
                    })
                    .modern_secondary(),
                )
                .child(when(
                    move || !showing_preview.get(),
                    move || {
                        text(move || {
                            copy.with(|i18n| {
                                i18n.borrow_mut().tr_ref(
                                    if row.get().editable {
                                        crate::i18n::FilesMessage::FileSourceEditable
                                    } else {
                                        crate::i18n::FilesMessage::FileSourceReadOnly
                                    },
                                    &[],
                                )
                            })
                        })
                        .modern_secondary()
                    },
                ))
        }))
        .into_element()
}

fn image_document_surface(
    row: ReadSignal<DocumentView>,
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    custody: CompositionPin,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    presentation: Presentation,
) -> AnyElement {
    let surface = presentation.surface;
    let modern = !matches!(surface, Surface::Legacy);
    let composing = custody.signal;
    let preview_open = signal(false);
    let preview_kind = signal(PreviewKind::Plain);
    let preview_available = computed(|| false);
    let showing_preview = computed(|| false);
    let detected = computed(|| None);
    let current = move || match surface {
        Surface::Independent(binding, _) => binding.with(|host| host.is_active()),
        _ => snapshot.with(|view| {
            view.active.as_ref() == Some(&row.get().file)
                && view
                    .scope
                    .as_ref()
                    .is_some_and(|scope| scope.workspace == row.get().workspace)
        }),
    };
    let button = move |label: UiText, intent| {
        document_action_button(
            row,
            owner,
            snapshot,
            composing,
            copy,
            surface,
            current,
            label,
            intent,
            image_action_icon(intent),
            true,
        )
    };
    let icon = move |label: UiText, intent| {
        document_action_button(
            row,
            owner,
            snapshot,
            composing,
            copy,
            surface,
            current,
            label,
            intent,
            image_action_icon(intent),
            false,
        )
    };
    let image_labels = move || {
        copy.with(|i18n| {
            let mut i18n = i18n.borrow_mut();
            ImageLabels {
                open: i18n.tr(MessageId::MediaImageOpen, &[]),
                preview: i18n.tr(MessageId::MediaImagePreview, &[]),
                copy: i18n.tr(MessageId::MediaImageCopy, &[]),
                close: i18n.tr(MessageId::MediaImageClose, &[]),
                loading: i18n.tr(MessageId::MediaImageLoading, &[]),
                unavailable: i18n.tr(MessageId::MediaImageReadFailed, &[]),
                zoom_in: i18n.tr(MessageId::MediaImageZoomIn, &[]),
                zoom_out: i18n.tr(MessageId::MediaImageZoomOut, &[]),
                fit: i18n.tr(MessageId::MediaImageFit, &[]),
                actual_size: i18n.tr(MessageId::MediaImageActualSize, &[]),
                controls_hint: i18n.tr(MessageId::MediaImageControlsHint, &[]),
            }
        })
    };

    let has_header = presentation.header.is_some();
    if let Some(header) = presentation.header.clone() {
        let action_dispatch = dispatch(owner, snapshot, composing, copy, surface);
        *header.on_action.borrow_mut() = Some(Rc::new(move |intent| {
            action_dispatch(row.get_untracked(), intent);
        }));
        *header.on_toggle_preview.borrow_mut() = None;
        let sync_header = header.clone();
        effect(move || {
            let document = row.get();
            let current = current();
            let metadata = body::format_mode_metadata(&document, None, false, copy);
            untracked(|| {
                let _ = sync_header.metadata.try_set(metadata);
                let _ = sync_header.is_image.try_set(true);
                let _ = sync_header.editable.try_set(document.editable);
                let _ = sync_header.dirty.try_set(false);
                let _ = sync_header.saving.try_set(document.saving);
                let _ = sync_header.current.try_set(current);
                let _ = sync_header.preview_available.try_set(false);
                let _ = sync_header.showing_preview.try_set(false);
                let _ = sync_header.has_document.try_set(true);
            });
        });
        cleanup(move || header.clear());
    }
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .gap(px(if modern { 0.0 } else { space::XS }))
        .children((!modern).then(|| {
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(space::SM))
                .pb(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .child(style::icon("image"))
                        .child(
                            text(move || {
                                row.get()
                                    .file
                                    .as_path()
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned()
                            })
                            .modern_type(typography::UI)
                            .text_color(style::color(ColorRole::Text)),
                        ),
                )
                .child(
                    button(
                        UiText::from_ref(crate::i18n::FilesMessage::FileCheckDisk),
                        EditorAction::CheckDisk,
                    )
                    .disabled_style(move |s| {
                        s.opacity(move || {
                            style::availability_opacity(row.get().saving || !current(), 1.0)
                        })
                    })
                    .disabled(move || composing.get() || row.get().saving || !current()),
                )
                .child(
                    button(
                        UiText::from_ref(crate::i18n::FilesMessage::FileClose),
                        EditorAction::Close,
                    )
                    .disabled_style(move |s| {
                        s.opacity(move || style::availability_opacity(!current(), 1.0))
                    })
                    .disabled(move || composing.get() || !current()),
                )
        }))
        .children((modern && !has_header).then(|| {
            body::mode_bar(
                body::Mode {
                    row,
                    composing,
                    showing_preview,
                    preview_available,
                    preview_open,
                    preview_kind,
                    detected,
                    copy,
                },
                current,
                icon,
            )
        }))
        .child(when(
            move || row.get().deleted,
            move || {
                ui_kit::surface::banner_strip(move || {
                    copy.with(|i18n| {
                        i18n.borrow_mut()
                            .tr_ref(crate::i18n::FilesMessage::FileOpenMissing, &[])
                    })
                })
            },
        ))
        .child(each(
            move || {
                row.with(|document| {
                    document
                        .image
                        .clone()
                        .map(|image| {
                            (
                                document.workspace.clone(),
                                document.file.clone(),
                                document.incarnation,
                                document.revision,
                                image,
                            )
                        })
                        .into_iter()
                        .collect::<Vec<_>>()
                })
            },
            |(workspace, file, incarnation, revision, _)| {
                (workspace.clone(), file.clone(), *incarnation, *revision)
            },
            move |entry, _| {
                let (_, file, incarnation, revision, image) = entry.get_untracked();
                let path = file.as_path();
                let label = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| path.to_str().unwrap_or("image"));
                let mime = image_mime_for_path(path);
                let request = ImageRequest::new(image.0.bytes(), mime, label);
                morino_ui_text::image::mount_tab_image(
                    format!(
                        "file-image-{}-{incarnation}-{revision}",
                        file.as_path().display()
                    ),
                    request,
                    image_labels,
                )
            },
        ))
        .into_element()
}

pub(super) fn image_mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("tif" | "tiff") => "image/tiff",
        _ => "application/octet-stream",
    }
}

/// Project the actor's flags into typed copy; the actor's English status string
/// is diagnostic data, never a user-facing localization key.
fn status_key(document: &DocumentView, pending: bool) -> crate::i18n::FilesMessage {
    if document.saving {
        crate::i18n::FilesMessage::FileStatusSaving
    } else if document.conflict {
        crate::i18n::FilesMessage::FileStatusConflict
    } else if document.deleted {
        crate::i18n::FilesMessage::FileStatusDeleted
    } else if document.error.is_some() {
        crate::i18n::FilesMessage::FileStatusFailed
    } else if pending || document.dirty {
        crate::i18n::FilesMessage::FileStatusDirty
    } else if !document.editable {
        // Noneditable also covers readonly resources and retiring documents;
        // it cannot truthfully be projected as a loading flag.
        crate::i18n::FilesMessage::FileSourceReadOnly
    } else {
        crate::i18n::FilesMessage::FileStatusSaved
    }
}

fn text_action_icon(intent: EditorAction) -> &'static str {
    match intent {
        EditorAction::Save | EditorAction::SaveAndClose => "save",
        EditorAction::Close | EditorAction::DiscardAndClose => "close",
        EditorAction::CheckDisk | EditorAction::RetryLoad | EditorAction::ReloadConflict => {
            "refresh-cw"
        }
        _ => "file-text",
    }
}

fn image_action_icon(intent: EditorAction) -> &'static str {
    match intent {
        EditorAction::Close => "close",
        EditorAction::CheckDisk | EditorAction::RetryLoad => "refresh-cw",
        _ => "image",
    }
}

#[allow(clippy::too_many_arguments)]
fn document_action_button(
    row: ReadSignal<DocumentView>,
    owner: Signal<Option<Editor>>,
    snapshot: Signal<EditorView>,
    composing: Signal<bool>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    surface: Surface,
    current: impl Fn() -> bool + Copy + 'static,
    label: UiText,
    intent: EditorAction,
    icon_name: &'static str,
    with_label: bool,
) -> ButtonElement {
    let accessible_label = label.clone();
    let action = dispatch(owner, snapshot, composing, copy, surface);
    let base = if with_label {
        ui_kit::button::labeled_button(ButtonTone::Secondary, ButtonSize::Default, icon_name).child(
            text(move || copy.with(|i18n| i18n.borrow_mut().render(&label))),
        )
    } else {
        ui_kit::button::icon_button(ButtonTone::Ghost, ButtonSize::Default, icon_name)
    };
    base.accessibility_label(move || {
        Some(
            copy.with(|i18n| i18n.borrow_mut().render(&accessible_label))
                .into(),
        )
    })
    .on_press(move || action(row.get_untracked(), intent))
    .disabled_style(move |s| s.opacity(move || style::availability_opacity(!current(), 1.0)))
    .disabled(move || composing.get() || !current())
}

fn preview_for(path: &Path, detected: bool) -> PreviewKind {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
    {
        PreviewKind::Markdown
    } else if detected {
        PreviewKind::Code
    } else {
        PreviewKind::Plain
    }
}
