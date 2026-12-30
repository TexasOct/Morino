//! One horizontally scrollable row; every command captures the root incarnation.
use std::{cell::RefCell, rc::Rc};

use morino_domain::settings::file_tree::{
    FileTreePreferenceChange, FileTreeSortDirection as SortDirection,
    FileTreeSortField as SortField,
};
use morino_plugin_sdk::i18n::{
    I18n,
    message::{UiText, UiValue},
};
use morino_ui_kit::{
    self as ui_kit,
    style::{
        self, ColorRole, ModernStyled,
        dimension::{COMPACT_CONTROL_HEIGHT, FILE_TREE_ICON, MOBILE_ICON_MD, MOBILE_ICON_XS},
        shape::{CONTROL, MOBILE_CONTROL},
        space,
        typography::MOBILE_SEGMENT,
    },
};
use nsh_core::{overlay::Align, prelude::*};

use super::{
    Create, FileCreateKind, ResourceTarget, Submit, TreeSource, refresh_available,
    refresh_available_without_ime, row_copy, shallow_item,
};
use crate::{
    TreeProjectionKind,
    browser::{FilesAction, FilesIntent},
    view::FilesModel,
};

/// A borderless tool; pointer feedback changes the foreground, not the surface.
fn tool() -> nsh_core::element::View {
    let clear = nsh_core::element::AdaptiveColor::TRANSPARENT;
    style::menu_trigger()
        .role(AccessibilityRole::Button)
        .justify_center()
        .w(px(COMPACT_CONTROL_HEIGHT))
        .h(px(COMPACT_CONTROL_HEIGHT))
        .style_when(style::is_touch_layout, |s| {
            s.w(|| px(style::mobile_touch_target()))
                .h(|| px(style::mobile_touch_target()))
                .rounded(px(MOBILE_CONTROL))
        })
        .px(px(0.0))
        .rounded(px(CONTROL))
        .bg(clear)
        .outline(px(0.0))
        .hover(|s| {
            s.bg(style::wash_surface())
                .text_color(style::color(ColorRole::IconActive))
        })
        .active(|s| {
            s.bg(style::raised_surface())
                .text_color(style::color(ColorRole::IconActive))
        })
        .selected(|s| {
            s.bg(style::selection_surface())
                .text_color(style::color(ColorRole::IconActive))
        })
        .text_color(style::color(ColorRole::Icon))
}
fn small(name: &str) -> impl IntoElement {
    style::adaptive_icon(name, FILE_TREE_ICON, MOBILE_ICON_MD)
}
fn sort_arrow(name: &str) -> impl IntoElement {
    style::adaptive_icon(name, FILE_TREE_ICON, MOBILE_ICON_XS)
}

type CopySignal = ReadSignal<Rc<RefCell<I18n>>>;
fn label(copy: CopySignal, id: impl Into<morino_plugin_sdk::i18n::message::MessageRef>) -> String {
    let id = id.into();
    copy.with(|i18n| i18n.borrow_mut().tr_ref(id, &[]))
}
fn direction_id(direction: SortDirection) -> crate::i18n::FilesMessage {
    match direction {
        SortDirection::Ascending => crate::i18n::FilesMessage::FileSortAscending,
        SortDirection::Descending => crate::i18n::FilesMessage::FileSortDescending,
    }
}

fn field_id(field: SortField) -> crate::i18n::FilesMessage {
    match field {
        SortField::Name => crate::i18n::FilesMessage::FileSortName,
        SortField::Type => crate::i18n::FilesMessage::FileSortType,
        SortField::Modified => crate::i18n::FilesMessage::FileSortModified,
    }
}

pub(super) fn toolbar(
    model: Prop<FilesModel>,
    tree: Memo<Option<TreeSource>>,
    submit: Submit,
    create: Create,
    selected_target: Signal<Option<ResourceTarget>>,
    refused: impl Fn(Result<(), UiText>) + Copy + 'static,
    copy: CopySignal,
) -> impl IntoElement {
    style::quiet_scroll()
        .horizontal()
        .flex_none()
        .min_w(px(0.0))
        .child(each(
            move || {
                tree.with(|tree| {
                    tree.as_ref()
                        .map(|(scope, root)| (scope.clone(), shallow_item(root), 0, false))
                        .into_iter()
                        .collect::<Vec<_>>()
                })
            },
            |(scope, root, _, _)| (scope.clone(), root.key.clone()),
            move |row, _| {
                let create = stored(create.clone());

                let (scope, root, _, _) = row.get_untracked();
                let key = root.key;
                let available_without_ime = {
                    let scope = scope.clone();
                    let key = key.clone();
                    computed(move || {
                        model.with(|model| refresh_available_without_ime(model, &scope, &key))
                    })
                };
                let available = {
                    let scope = scope.clone();
                    let key = key.clone();
                    computed(move || model.with(|model| refresh_available(model, &scope, &key)))
                };
                let submit = stored(submit.clone());
                let reconnect = stored(use_context::<crate::view::FilesReconnect>());
                let dispatch = move |action| {
                    if !available.get_untracked() {
                        return;
                    }
                    refused(submit.with(|submit| {
                        submit(FilesIntent {
                            scope: scope.clone(),
                            key: key.clone(),
                            action,
                        })
                    }));
                };
                let dispatch = stored(dispatch);
                let refresh_without_ime = move || {
                    available_without_ime.get()
                        || (reconnect.with(|r| r.is_some()) && model.with(|m| !m.connected()))
                };
                let refresh_enabled = move || {
                    available.get()
                        || (reconnect.with(|r| r.is_some())
                            && model.with(|m| !m.connected() && !m.files_composing()))
                };
                let preferences = move || model.with(|model| model.files().preferences);
                let refresh_label = move || {
                    let root = row.get().1;
                    let path = match row_copy(&root).0 {
                        UiText::Verbatim(value) => value,
                        _ => root.name,
                    };
                    copy.with(|i18n| {
                        i18n.borrow_mut().render(
                            &UiText::from_ref(crate::i18n::FilesMessage::FileRefreshDirectory)
                                .with_arg("path", UiValue::Text(path)),
                        )
                    })
                };
                ui_kit::row::pane_toolbar()
                    .py(px(space::SM))
                    .gap(px(space::XXS))
                    .style_when(style::is_touch_layout, |s| {
                        s.py(px(space::MOBILE_SECTION_GAP)).gap(px(space::XS))
                    })
                    .child(
                        ui_kit::occlusion::menu()
                            .placement(Placement::Bottom)
                            .align(Align::Start)
                            .offset(Points(space::XS))
                            .popup_style(|s| s.modern_menu_card())
                            .trigger(
                                tool()
                                    .flex_none()
                                    .w(auto())
                                    .px(px(space::SM))
                                    .style_when(style::is_touch_layout, |s| {
                                        s.w(auto())
                                            .h(|| px(style::mobile_touch_target()))
                                            .px(px(space::MD))
                                            .gap(px(space::SM))
                                            .modern_type(MOBILE_SEGMENT)
                                            .rounded(px(MOBILE_CONTROL))
                                    })
                                    .bg(style::wash_surface())
                                    .label(move || {
                                        format!(
                                            "{}: {}",
                                            label(copy, crate::i18n::FilesMessage::FileSortField),
                                            label(copy, field_id(preferences().field))
                                        )
                                    })
                                    .disabled_style(move |s| {
                                        s.opacity(move || {
                                            style::availability_opacity(
                                                !available_without_ime.get(),
                                                1.0,
                                            )
                                        })
                                    })
                                    .disabled(move || !available.get())
                                    .child(
                                        text(move || label(copy, field_id(preferences().field)))
                                            .text_color(style::color(ColorRole::Text)),
                                    )
                                    .gap(px(space::XS))
                                    .child(dynamic(move || {
                                        sort_arrow(match preferences().direction {
                                            SortDirection::Ascending => "arrow-up",
                                            SortDirection::Descending => "arrow-down",
                                        })
                                    })),
                            )
                            .child(each(
                                || vec![SortField::Name, SortField::Type, SortField::Modified],
                                |field| *field as u8,
                                move |field, _| {
                                    let field = field.get_untracked();
                                    ui_kit::menu::reactive_menu_radio_item(
                                        Some(match field {
                                            SortField::Name => "file",
                                            SortField::Type => "folder",
                                            SortField::Modified => "clock",
                                        }),
                                        move || label(copy, field_id(field)),
                                        move || preferences().field == field,
                                    )
                                    .disabled_style(move |s| {
                                        s.opacity(move || {
                                            style::availability_opacity(
                                                !available_without_ime.get(),
                                                1.0,
                                            )
                                        })
                                    })
                                    .disabled(move || !available.get())
                                    .on_select(move || {
                                        dispatch.with(|dispatch| {
                                            dispatch(FilesAction::SetPreferences(
                                                FileTreePreferenceChange::SortField(field),
                                            ))
                                        });
                                    })
                                },
                            ))
                            .child(
                                ui_kit::menu::reactive_menu_item(None, move || {
                                    label(copy, direction_id(preferences().direction))
                                })
                                .disabled_style(move |s| {
                                    s.opacity(move || {
                                        style::availability_opacity(
                                            !available_without_ime.get(),
                                            1.0,
                                        )
                                    })
                                })
                                .disabled(move || !available.get())
                                .on_select(move || {
                                    dispatch.with(|dispatch| {
                                        dispatch(FilesAction::SetPreferences(
                                            FileTreePreferenceChange::ToggleDirection,
                                        ))
                                    });
                                }),
                            ),
                    )
                    .child(view().flex_1().min_w(px(0.0)))
                    .children(
                        [
                            (FileCreateKind::File, crate::i18n::FilesMessage::FileNewFile, "file-plus"),
                            (
                                FileCreateKind::Directory,
                                crate::i18n::FilesMessage::FileNewFolder,
                                "folder-plus",
                            ),
                        ]
                        .into_iter()
                        .map(move |(kind, id, icon)| {
                            let trigger = element_ref();
                            let can_create = move || {
                                kind == FileCreateKind::File
                                    || model.with(|m| m.files().can_create_directory)
                            };
                            tool()
                                .element_ref(&trigger)
                                // The inline form returns keyboard focus here on dismissal.
                                .focusable(true)
                                .flex_none()
                                .label(move || {
                                    if can_create() {
                                        label(copy, id)
                                    } else {
                                        format!(
                                            "{} · {}",
                                            label(copy, id),
                                            label(copy, crate::i18n::FilesMessage::FileCreateDirectoryUnsupported)
                                        )
                                    }
                                })
                                .disabled_style(move |s| {
                                    s.opacity(move || {
                                        style::availability_opacity(
                                            !available_without_ime.get() || !can_create(),
                                            1.0,
                                        )
                                    })
                                })
                                .disabled(move || !available.get() || !can_create())
                                .on_press(move || {
                                    if !available.get_untracked() || !untracked(can_create) {
                                        return;
                                    }
                                    let (scope, root, _, _) = row.get_untracked();
                                    let target =
                                        selected_target.get_untracked().unwrap_or_else(|| {
                                            ResourceTarget::new(scope.clone(), &root)
                                        });
                                    let current = model.with_untracked(|m| {
                                        !(target.is_symlink
                                            && target.kind == TreeProjectionKind::Directory)
                                            && target.scope == scope
                                            && m.files().tree.as_ref().is_some_and(|root| {
                                                target.create_target().matches(root)
                                            })
                                    });
                                    if !current {
                                        refused(Err(UiText::from_ref(
                                            crate::i18n::FilesMessage::FileCreateSelectionStale,
                                        )));
                                        return;
                                    }
                                    let mut target = target.create_target();
                                    target.create_kind = kind;
                                    refused(create.with(|create| create(target, trigger)));
                                })
                                .child(small(icon))
                        }),
                    )
                    .child(
                        tool()
                            .flex_none()
                            .label(move || label(copy, crate::i18n::FilesMessage::FileShowHidden))
                            .accessibility_state(move || nsh_core::AccessibilityState {
                                selected: preferences().show_hidden,
                                ..Default::default()
                            })
                            .style_when(
                                move || preferences().show_hidden,
                                |s| {
                                    s.rounded(px(CONTROL))
                                        .bg(style::selection_surface())
                                        .text_color(style::color(ColorRole::Link))
                                },
                            )
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(!available_without_ime.get(), 1.0)
                                })
                            })
                            .disabled(move || !available.get())
                            .on_press(move || {
                                dispatch.with(|dispatch| {
                                    dispatch(FilesAction::SetPreferences(
                                        FileTreePreferenceChange::ToggleHidden,
                                    ))
                                });
                            })
                            .child(dynamic(move || {
                                small(if preferences().show_hidden {
                                    "eye"
                                } else {
                                    "eye-off"
                                })
                            })),
                    )
                    .child(
                        tool()
                            .flex_none()
                            .hover(|s| {
                                s.bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
                                    .text_color(style::color(ColorRole::Text))
                            })
                            .active(|s| {
                                s.bg(nsh_core::element::AdaptiveColor::TRANSPARENT)
                                    .text_color(style::color(ColorRole::Link))
                            })
                            .label(refresh_label)
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(!refresh_without_ime(), 1.0)
                                })
                            })
                            .disabled(move || !refresh_enabled())
                            .on_press(move || {
                                if available.get_untracked() {
                                    dispatch.with(|dispatch| dispatch(FilesAction::Refresh));
                                } else if model.with_untracked(|m| !m.connected() && !m.files_composing()) {
                                    reconnect.with(|reconnect| {
                                        if let Some(reconnect) = reconnect {
                                            (reconnect.0)();
                                        }
                                    });
                                }
                            })
                            .child(
                                style::adaptive_icon("refresh-cw", FILE_TREE_ICON, MOBILE_ICON_MD)
                                    .style_when(
                                        move || {
                                            model.with(|m| m.files().loading.is_some())
                                                && style::animations_active()
                                        },
                                        |s| s.animate_spin(),
                                    )
                                    .accessibility_elements_hidden(true),
                            ),
                    )
            },
        ))
}
