//! Draft checkout choices are pinned to commits, even when a branch moves.
use std::rc::Rc;

use morino_i18n::message::MessageId;
use morino_ui_kit::style;
use morino_ui_surface::plugin::HostBridge;
use nsh_core::prelude::*;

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
        let pinned = computed(move || target.with(|v| v.as_ref()?.worktree_base.clone()));
        let isolated = signal(pinned.get_untracked().is_some());
        let generation = signal(0u64);
        let rows = signal(Vec::<DraftBranch>::new());
        let loading = signal(false);
        let selected = signal(None::<String>);
        let scope = computed(move || {
            target.with(|t| t.as_ref().map(|t| (t.backend.clone(), t.project.clone())))
        });
        effect(move || {
            scope.get();
            if already_isolated.get() {
                isolated.set(false);
                target.update(|v| {
                    if let Some(t) = v {
                        t.worktree_base = None;
                    }
                });
            } else {
                isolated.set(pinned.get_untracked().is_some());
            }
        });
        effect(move || {
            let current = origin.get();
            let visit = generation.get_untracked().wrapping_add(1);
            generation.set(visit);
            rows.set(Vec::new());
            selected.set(None);
            loading.set(false);
            if !isolated.get() || already_isolated.get() {
                return;
            }
            let (Some(provider), Some(source)) = (&provider, current) else {
                return;
            };
            let Ok(query) = (provider.branches)(source.clone()) else {
                return;
            };
            loading.set(true);
            spawn(async move {
                loop {
                    if generation.try_get() != Some(visit)
                        || origin.try_get().flatten().as_ref() != Some(&source)
                        || isolated.try_get() != Some(true)
                        || already_isolated.try_get() == Some(true)
                    {
                        return;
                    }
                    if let Some(result) = (query.poll)() {
                        loading.set(false);
                        if let Ok(mut branches) = result {
                            branches.sort_by_key(|r| !r.current);
                            let pin = pinned.get_untracked();
                            // Never silently rebase a restored draft onto a new HEAD.
                            let chosen = match pin {
                                Some(oid) => branches.iter().find(|r| r.oid == oid),
                                None => branches.first(),
                            };
                            if let Some(branch) = chosen {
                                selected.set(Some(branch.name.clone()));
                                target.update(|v| {
                                    if let Some(t) = v {
                                        t.worktree_base = Some(branch.oid.clone());
                                    }
                                });
                            }
                            rows.set(branches);
                        }
                        return;
                    }
                    nsh_core::element::timer(std::time::Duration::from_millis(30)).await;
                }
            });
        });
        let ready = computed(move || {
            already_isolated.get() || !isolated.get() || pinned.get().is_some()
        });
        let mode_label = move |mode| {
            tr(
                copy,
                if mode {
                    MessageId::WorkspaceDraftFolderWorktree
                } else {
                    MessageId::WorkspaceDraftFolderProject
                },
            )
        };
        let mode = composer_pill_picker(
            || ComposerPickerKind::Options,
            copy,
            PickerSearch::new(),
            move || already_isolated.get() || scope.get().is_none() || origin.get().is_none(),
            move || tr(copy, MessageId::WorkspaceDraftCheckoutFolder),
            move || mode_label(already_isolated.get() || isolated.get()),
            move || {
                let visit = generation.get();
                [false, true]
                    .into_iter()
                    .map(|mode| {
                        option(
                            mode.to_string(),
                            mode_label(mode),
                            mode == isolated.get(),
                            move || {
                                if visit != generation.get_untracked()
                                    || already_isolated.get_untracked()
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
            move || tr(copy, MessageId::WorkspaceDraftBranchBase),
            move || {
                selected
                    .get()
                    .or_else(|| pinned.get().map(|s| s.chars().take(10).collect()))
                    .unwrap_or_else(|| {
                        tr(
                            copy,
                            if loading.get() {
                                MessageId::ComposerLoadingChoices
                            } else {
                                MessageId::WorkspaceDraftCheckoutUnavailable
                            },
                        )
                    })
            },
            move || {
                let visit = generation.get();
                rows.get()
                    .into_iter()
                    .map(|row| {
                        let short_oid: String = row.oid.chars().take(10).collect();
                        let mut choice = option(
                            row.name.clone(),
                            row.name.clone(),
                            selected.get().as_ref() == Some(&row.name),
                            move || {
                                if generation.get_untracked() != visit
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
