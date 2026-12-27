//! Draft checkout choices are pinned to commits, even when a branch moves.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use morino_ui_kit::style;
use morino_ui_surface::plugin::HostBridge;
use nsh_core::{element::linked_signal, prelude::*};

use super::{Controls, DraftCatalog, tr};
use crate::composer::view::{
    ComposerPickerKind, ComposerPickerOption, PickerSearch, composer_pill_picker,
};

pub use morino_ui_core::runtime::draft::DraftBranch;

pub struct BranchQuery {
    pub poll: Box<dyn Fn() -> Option<Result<Vec<DraftBranch>, String>>>,
}

fn option(
    id: String,
    label: String,
    selected: bool,
    select: impl Fn() + 'static,
) -> ComposerPickerOption {
    ComposerPickerOption {
        id,
        label,
        selected,
        select: Rc::new(select),
        enabled: Rc::new(|| true),
        aria_label: None,
        description: None,
        tooltip: None,
        mark: None,
        group: None,
    }
}

impl Controls {
    pub(in crate::surface) fn checkout(self, host: &HostBridge) -> (Memo<bool>, AnyElement) {
        let Self {
            origin,
            target,
            copy,
            ..
        } = self;
        let provider = host.service::<DraftCatalog>();
        let already_isolated = computed(move || origin.get().is_some_and(|o| o.isolated));
        let pinned = computed(move || {
            (!already_isolated.get())
                .then(|| target.with(|v| v.as_ref()?.worktree_base.clone()))
                .flatten()
        });
        let scope = computed(move || {
            target.with(|t| t.as_ref().map(|t| (t.backend.clone(), t.project.clone())))
        });
        // The mode follows the restored draft when the target or isolated
        // origin changes, then belongs to the user until that key changes.
        // Reading the pin untracked keeps choosing a branch from resetting the
        // mode and restarting the branch query.
        let isolated = linked_signal(move || {
            let _ = scope.get();
            !already_isolated.get() && pinned.with_untracked(|value| value.is_some())
        });
        let query_key = computed(move || (origin.get(), isolated.get()));
        let rows = linked_signal(move || {
            let _ = query_key.get();
            Vec::<DraftBranch>::new()
        });
        let loading = linked_signal(move || {
            let _ = query_key.get();
            false
        });
        let selected = linked_signal(move || {
            let _ = query_key.get();
            None::<String>
        });
        let generation = Rc::new(Cell::new(0u64));
        let task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
        let endpoint = task.clone();
        cleanup(move || {
            if let Some(handle) = endpoint.borrow_mut().take() {
                handle.cancel();
            }
        });
        let effect_generation = generation.clone();
        effect(move || {
            let current = origin.get();
            let isolating = isolated.get();
            let already = already_isolated.get();
            if let Some(handle) = task.borrow_mut().take() {
                handle.cancel();
            }
            let visit = effect_generation.get().wrapping_add(1);
            effect_generation.set(visit);
            if !isolating || already {
                return;
            }
            let (Some(provider), Some(source)) = (provider.clone(), current.clone()) else {
                return;
            };
            let task_generation = effect_generation.clone();
            let task_origin = origin;
            let task_rows = rows;
            let task_loading = loading;
            let task_selected = selected;
            let task_target = target;
            let task_pinned = pinned;
            let handle = spawn(async move {
                let Ok(query) = (provider.branches)(source.clone()) else {
                    return;
                };
                if task_generation.get() != visit {
                    return;
                }
                task_loading.set(true);
                loop {
                    if task_generation.get() != visit
                        || task_origin.try_get().flatten().as_ref() != Some(&source)
                    {
                        return;
                    }
                    if let Some(result) = (query.poll)() {
                        task_loading.set(false);
                        if let Ok(mut branches) = result {
                            branches.sort_by_key(|r| !r.current);
                            let pin = task_pinned.get_untracked();
                            // Never silently rebase a restored draft onto a new HEAD.
                            let chosen = match pin {
                                Some(oid) => branches.iter().find(|r| r.oid == oid),
                                None => branches.first(),
                            };
                            if let Some(branch) = chosen {
                                task_selected.set(Some(branch.name.clone()));
                                task_target.update(|v| {
                                    if let Some(t) = v {
                                        t.worktree_base = Some(branch.oid.clone());
                                    }
                                });
                            }
                            task_rows.set(branches);
                        }
                        return;
                    }
                    nsh_core::element::timer(std::time::Duration::from_millis(30)).await;
                }
            });
            *task.borrow_mut() = Some(handle);
        });
        let ready =
            computed(move || already_isolated.get() || !isolated.get() || pinned.get().is_some());
        let mode_label = move |mode| {
            tr(
                copy,
                if mode {
                    crate::i18n::SessionsMessage::WorkspaceDraftFolderWorktree
                } else {
                    crate::i18n::SessionsMessage::WorkspaceDraftFolderProject
                },
            )
        };
        let mode = composer_pill_picker(
            || ComposerPickerKind::Options,
            copy,
            PickerSearch::new(),
            move || already_isolated.get() || scope.get().is_none() || origin.get().is_none(),
            move || {
                tr(
                    copy,
                    crate::i18n::SessionsMessage::WorkspaceDraftCheckoutFolder,
                )
            },
            move || mode_label(already_isolated.get() || isolated.get()),
            move || {
                [false, true]
                    .into_iter()
                    .map(|mode| {
                        option(
                            mode.to_string(),
                            mode_label(mode),
                            mode == isolated.get(),
                            move || {
                                if already_isolated.get_untracked()
                                    || mode == isolated.get_untracked()
                                {
                                    return;
                                }
                                batch(|| {
                                    isolated.set(mode);
                                    if !mode {
                                        target.update(|v| {
                                            if let Some(t) = v {
                                                t.worktree_base = None;
                                            }
                                        });
                                    }
                                });
                            },
                        )
                    })
                    .collect()
            },
            || true,
            move || {
                dynamic(move || {
                    style::icon(if already_isolated.get() || isolated.get() {
                        "worktree"
                    } else {
                        "folder"
                    })
                    .size(px(style::dimension::MENU_ICON))
                    .text_color(style::color(style::ColorRole::Muted))
                })
                .into_element()
            },
        );
        let branch = composer_pill_picker(
            || ComposerPickerKind::Options,
            copy,
            PickerSearch::new(),
            move || loading.get() || rows.with(Vec::is_empty),
            move || tr(copy, crate::i18n::SessionsMessage::WorkspaceDraftBranchBase),
            move || {
                selected
                    .get()
                    .or_else(|| pinned.get().map(|s| s.chars().take(10).collect()))
                    .unwrap_or_else(|| {
                        tr(
                            copy,
                            if loading.get() {
                                crate::i18n::SessionsMessage::ComposerLoadingChoices
                            } else {
                                crate::i18n::SessionsMessage::WorkspaceDraftCheckoutUnavailable
                            },
                        )
                    })
            },
            move || {
                let visit = generation.get();
                rows.get()
                    .into_iter()
                    .map(|row| {
                        let generation = generation.clone();
                        let short_oid: String = row.oid.chars().take(10).collect();
                        let mut choice = option(
                            row.name.clone(),
                            row.name.clone(),
                            selected.get().as_ref() == Some(&row.name),
                            move || {
                                if generation.get() != visit
                                    || !isolated.get_untracked()
                                    || already_isolated.get_untracked()
                                {
                                    return;
                                }
                                selected.set(Some(row.name.clone()));
                                target.update(|v| {
                                    if let Some(t) = v {
                                        t.worktree_base = Some(row.oid.clone());
                                    }
                                });
                            },
                        );
                        choice.description = Some(short_oid);
                        choice
                    })
                    .collect()
            },
            || true,
            || {
                style::icon("git-branch")
                    .size(px(style::dimension::MENU_ICON))
                    .text_color(style::color(style::ColorRole::Muted))
                    .into_element()
            },
        );
        (
            ready,
            view()
                .flex_row()
                .items_center()
                .gap(px(style::space::SM))
                .child(mode)
                .child(
                    view()
                        .style_when(
                            move || already_isolated.get() || !isolated.get(),
                            |s| s.hidden(),
                        )
                        .child(branch),
                )
                .into_element(),
        )
    }
}
