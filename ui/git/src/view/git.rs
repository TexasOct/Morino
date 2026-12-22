//! Bounded, read-only Git pane. Exact returned targets, never display labels,
//! are captured for history and immutable first-parent file reads.
use std::{
    cell::RefCell,
    hash::{Hash, Hasher},
    rc::Rc,
};

use nsh_core::prelude::*;
use octarium_api::git::{GitCommitFile, GitCommitTarget};
use octarium_i18n::{
    I18n,
    message::{MessageId, UiText, UiValue},
};
use octarium_ui_kit::design::FeedbackLevel;

mod changes;
mod dock;
mod head;
pub(crate) mod header;
mod labels;
mod patch_view;
mod presentation;
mod start;
mod status;
pub mod tab;
#[cfg(test)]
mod tests;
pub mod tiled;
pub use dock::GitDockProps;

/// The window's resolved, reactive locale; changing it preserves Git selections.
pub type GitCopy = ReadSignal<Rc<RefCell<I18n>>>;

fn tr(copy: GitCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

fn count(copy: GitCopy, id: MessageId, value: usize) -> String {
    copy.with(|i18n| {
        i18n.borrow_mut()
            .tr(id, &[("count", UiValue::Unsigned(value as u64))])
    })
}
use octarium_ui_kit::{
    file_icons,
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};

fn compact_git_segment(icon: &str) -> nsh_base::ButtonElement {
    style::equal_segment(icon)
        .modern_type(typography::TAB)
        .min_h(px(dimension::GIT_FIELD_HEIGHT))
        .px(px(space::XS))
        .py(px(space::XXS))
        .gap(px(space::XS))
        .style_when(style::is_mobile_layout, |s| {
            s.modern_type(typography::MOBILE_SEGMENT)
                .min_h(px(dimension::MOBILE_SEGMENT_HEIGHT))
                .px(px(space::SM))
                .gap(px(space::SM))
        })
}

fn changed_file_icon() -> Svg {
    style::adaptive_icon("file", dimension::FILE_TREE_ICON, dimension::MOBILE_ICON_MD)
        .flex_none()
        .text_color(style::color(ColorRole::Quiet))
        .pointer_events(nsh_core::PointerEvents::None)
}

fn changed_file_icon_for(name: impl Fn() -> String + 'static) -> Svg {
    nsh_core::element::svg(move || file_icons::file_source(&name()))
        .size(px(dimension::FILE_TREE_ICON))
        .style_when(style::is_touch_layout, |s| {
            s.size(px(dimension::MOBILE_ICON_MD))
        })
        .flex_none()
        .pointer_events(nsh_core::PointerEvents::None)
}

fn folder_icon_for(
    name: impl Fn() -> String + 'static,
    expanded: impl Fn() -> bool + 'static,
) -> Svg {
    nsh_core::element::svg(move || file_icons::folder_source(&name(), expanded()))
        .size(px(dimension::FILE_TREE_ICON))
        .style_when(style::is_touch_layout, |s| {
            s.size(px(dimension::MOBILE_ICON_MD))
        })
        .flex_none()
        .pointer_events(nsh_core::PointerEvents::None)
}

fn git_field_height() -> impl Fn() -> f32 + Copy {
    let type_role = style::ui_type(typography::TAB);
    move || {
        dimension::GIT_FIELD_HEIGHT
            .max(type_role().line_height + (space::XS + dimension::BORDER) * 2.0)
    }
}

fn git_field_frame<T: ModernStyled>(element: T) -> T {
    let height = git_field_height();
    element
        .h(move || px(height()))
        .min_w(px(0.0))
        .modern_type(typography::TAB)
        .text_color(style::color(ColorRole::Body))
        .bg(style::wash_surface())
        .rounded(px(style::shape::PICKER_SEARCH))
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .px(px(space::SM))
}

fn git_field_icon(name: &str) -> Svg {
    style::icon(name)
        .size(px(dimension::COMPACT_ICON))
        .flex_none()
        .text_color(style::color(ColorRole::Muted))
        .pointer_events(nsh_core::PointerEvents::None)
}

fn git_search_field(input: impl ModernStyled + IntoElement) -> View {
    // The native input owns the full field, including the area under the SVG.
    view()
        .relative()
        .min_w(px(0.0))
        .child(
            git_field_frame(input)
                .w_full()
                .pr(px(space::SM))
                .pl(px(space::SM + dimension::COMPACT_ICON + space::XS)),
        )
        .child(
            view()
                .absolute()
                .left(px(space::SM))
                .top(px(0.0))
                .bottom(px(0.0))
                .flex_row()
                .items_center()
                .pointer_events(nsh_core::PointerEvents::None)
                .child(git_field_icon("search")),
        )
}

use crate::{
    reader::{GitAction, GitIntent, GitLogPage, GitPresence, GitScope, GitView, LOG_PAGE},
    setup::SetupStep,
};

/// Opens a linked worktree the pane just created as an application workspace.
/// Registration and navigation belong to the host; the pane knows only the
/// exact path it asked Git to create.
pub use octarium_ui_surface::plugin::WorkspaceOpen as GitWorkspaceOpen;

/// Opens Git beside the current same-workspace source pane. An error is a
/// localizable refusal shown by the drawer without changing the layout.
#[derive(Clone)]
pub struct OpenGitBeside(
    pub Rc<dyn Fn(crate::reader::GitScope, Option<GitCommitTarget>) -> Result<(), UiText>>,
);

/// Admits one exact Git intent into the reader; `Err` is shown as refusal.
pub type Submit = Rc<dyn Fn(GitIntent) -> Result<(), String>>;

pub fn unavailable_submit() -> Submit {
    Rc::new(|_| Err("Git connection unavailable".into()))
}

/// Diameter of a commit's rail mark.
const RAIL_DOT: f32 = 9.0;
const HISTORY_ROW_HEIGHT: f32 = 50.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum GitTab {
    Changes,
    Log,
}

// Row ownership follows immutable authority, not an individual read operation.
#[derive(Clone, PartialEq, Eq)]
struct HistoryIdentity(GitScope, GitCommitTarget);
impl Hash for HistoryIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.workspace.hash(state);
        self.0.request.hash(state);
        self.0.incarnation.hash(state);
        self.1.workspace.hash(state);
        self.1.service.hash(state);
        self.1.repository.common_directory.hash(state);
        self.1.repository.git_directory.hash(state);
        self.1.repository.worktree_root.hash(state);
        self.1.repository.workspace_root.hash(state);
        self.1.commit.oid.hash(state);
        self.1.range_base.hash(state);
    }
}

/// A change row belongs to a path within one commit, never to a position.
#[derive(Clone, PartialEq, Eq)]
struct ChangeIdentity(HistoryIdentity, String);
impl Hash for ChangeIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
        self.1.hash(state);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileIdentity(HistoryIdentity, GitCommitFile);
impl Hash for FileIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
        self.1.path.as_bytes().hash(state);
        self.1
            .original_path
            .as_ref()
            .map(|path| path.as_bytes())
            .hash(state);
    }
}

fn history_available(view: &GitView, identity: &HistoryIdentity) -> bool {
    !view.loading
        && view.scope.as_ref() == Some(&identity.0)
        && view.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.workspace == identity.1.workspace
                && snapshot.service == identity.1.service
                && snapshot.repository == identity.1.repository
                && snapshot.value.log.contains(&identity.1.commit)
        })
}

fn repository(model: &Prop<GitView>) -> bool {
    model.with(|m| matches!(m.presence, GitPresence::Repository))
}

fn displayed_repository(model: &Prop<GitView>) -> bool {
    model.with(GitView::displayed_repository)
}

fn file_available(view: &GitView, identity: &FileIdentity) -> bool {
    !view.loading
        && view.scope.as_ref() == Some(&identity.0.0)
        && view.knows_commit(&identity.0.1)
        && view.target.as_ref() == Some(&identity.0.1)
        && view.changes.as_ref().is_some_and(|changes| {
            changes.commit == identity.0.1.commit
                && changes.base == identity.0.1.comparison_base()
                && changes.files.contains(&identity.1)
        })
}

/// Locale-aware Git pane.
pub fn git_panel_localized(
    model: Prop<GitView>,
    admit: Submit,
    blocked: Memo<bool>,
    visible: Memo<bool>,
    copy: GitCopy,
) -> impl IntoElement {
    let tile = use_context::<tiled::OpenGitTile>();
    let open_beside = use_context::<OpenGitBeside>();
    let beside_feedback = use_context::<crate::view::GitFeedback>();
    let has_tile = tile.is_some();
    // A form the reader asked for, not a step the repository derived. It is
    // cleared as soon as the fact it writes becomes true.
    let requested = signal(None::<SetupStep>);
    let active_tab = signal(GitTab::Changes);
    let list_ref = element_ref();
    let scrolled = signal(false);
    let pending_log_refresh = signal(false);
    let pending_scroll_top = signal(false);
    let want_older = signal(false);
    let want_newer = signal(false);
    let asked_older = signal(None::<usize>);
    let asked_newer = signal(None::<usize>);
    let history_body_size = signal(Size::new(Points(0.0), Points(0.0)));
    let preferred_history_height = signal(None::<f32>);
    let history_split = computed(move || {
        let size = history_body_size.get();
        let has_detail = !has_tile && model.with(|m| m.target.is_some());
        let seam = if has_detail {
            dimension::RESIZE_HANDLE.min(size.height.0)
        } else {
            0.0
        };
        let available = (size.height.0 - seam).max(0.0);
        let min = 96.0_f32.min(available * 0.5);
        let wanted = preferred_history_height.get().unwrap_or(available * 0.55);
        let height = if seam > 0.0 {
            wanted.clamp(min, available - min)
        } else {
            available
        };
        octarium_ui_surface::frame::SplitterLayout {
            bounds: [0.0, height, size.width.0, seam],
            ratio: if available > 0.0 {
                height / available
            } else {
                0.0
            },
            available,
        }
    });
    let feedback = use_context::<crate::view::GitFeedback>();
    let link_state = use_context::<crate::view::GitLinkState>();
    let reconnect = use_context::<crate::view::GitReconnect>();
    let submit: Rc<dyn Fn(GitIntent) -> Result<(), String>> = Rc::new(move |intent: GitIntent| {
        let request_kind = intent.action.request_kind();
        let result = admit(intent);
        if let (Some(feedback), Err(error)) = (&feedback, &result) {
            let phase = link_state
                .map(|state| state.0.get_untracked())
                .unwrap_or(octarium_ui_surface::plugin::LinkPhase::Connected);
            match octarium_ui_surface::plugin::evaluate_error_text(request_kind, error, phase) {
                octarium_ui_surface::plugin::FailureDisposition::Silent => {}
                octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                    if let Some(reconnect) = &reconnect {
                        (reconnect.0)();
                    }
                }
                octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                    if let Some(reconnect) = &reconnect {
                        (reconnect.0)();
                    }
                    (feedback.0)(text, FeedbackLevel::Error);
                }
                octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                    (feedback.0)(text, FeedbackLevel::Error);
                }
            }
        }
        result
    });
    // Only a real failure is an error worth interrupting for. Absence, an
    // unusable repository and setup refusals stay inside the pane.
    crate::view::observe_error(move || {
        model.with(|m| {
            let view = m;
            if matches!(view.presence, GitPresence::Failed) {
                return view.diagnostic.clone().or_else(|| view.error.clone());
            }
            view.error.clone()
        })
    });
    crate::view::observe_error(move || model.with(|m| m.setup.refusal.clone()));
    // Facts settle a request: once the worktree exists or a remote is set, the
    // form that asked for it has nothing left to say.
    effect(move || {
        let remote_set = model.with(|m| {
            m.snapshot
                .as_ref()
                .is_some_and(|s| !s.value.remotes.is_empty())
        });
        // The worktree form stays open after it succeeds: the same card becomes
        // the receipt for what it created (the exact path and the action that
        // opens it). Closing it there would drop the only way back to the tree.
        match requested.get() {
            Some(SetupStep::Remote) if remote_set => requested.set(None),
            _ => {}
        }
        // A dismissal still closes it, and so does leaving the step behind.
        if requested.get() == Some(SetupStep::Worktree)
            && model.with(|m| m.setup.dismissed_worktree)
        {
            requested.set(None);
        }
    });
    let open = use_context::<GitWorkspaceOpen>();
    let drafts = start::Drafts::new();
    // Probe facts seed the drafts once; typed input always wins.
    let seeded = drafts.clone();
    effect(move || {
        let (branch, name, email) = model.with(|m| {
            let setup = &m.setup;
            (
                setup.branch.clone(),
                setup.identity_name.clone(),
                setup.identity_email.clone(),
            )
        });
        if seeded.branch.get().is_empty() && !branch.is_empty() {
            seeded.branch.set(branch);
        }
        if seeded.name.get().is_empty() && !name.is_empty() {
            seeded.name.set(name);
        }
        if seeded.email.get().is_empty() && !email.is_empty() {
            seeded.email.set(email);
        }
        // The worktree card derives a sibling destination from the repository
        // the pane already resolved.
        if model.with(|m| m.setup_step() == Some(crate::setup::SetupStep::Worktree))
            && let Some(root) = model.with(|m| {
                m.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.repository.worktree_root.clone())
            })
        {
            seeded.seed_worktree(&root);
        }
    });
    // Facts for the guidance cards come from the probe, not from assumptions:
    // a root without a repository has no status to read. A refusal or an
    // in-flight read stops this from repeating.
    let probe_submit = submit.clone();
    effect(move || {
        let needs = model.with(|m| {
            let view = m;
            !matches!(
                view.presence,
                GitPresence::Repository | GitPresence::Unknown
            ) && view.probe.is_none()
                && !view.loading
                && view.setup.refusal.is_none()
        });
        if needs {
            start::admit(&model, &probe_submit, || GitAction::Probe);
        }
    });
    let observe_once = submit.clone();
    // One attempt per scope, not per frame: a failed observation leaves the
    // snapshot empty without raising loading, which would otherwise loop,
    // while switching workspaces or worktrees always observes the new scope.
    let observed = signal(None::<GitScope>);
    effect(move || {
        let scope = model.with(|m| m.scope.clone());
        let Some(scope) = scope else {
            if observed.get_untracked().is_some() {
                observed.set(None);
            }
            return;
        };
        if observed.get().as_ref() == Some(&scope) {
            return;
        }
        let needs = model.with(|m| {
            matches!(m.presence, GitPresence::Repository) && m.snapshot.is_none() && !m.loading
        });
        if needs {
            observed.set(Some(scope.clone()));
            let generation = model.with(|m| m.generation);
            let _ = observe_once(GitIntent {
                scope,
                generation,
                action: GitAction::Observe,
            });
        }
    });
    let refresh = submit.clone();
    let setup_submit = submit.clone();
    let history = submit.clone();
    let tab_submit = submit.clone();
    let tab_type = style::ui_type(typography::TAB);
    let back_submit = submit.clone();
    let older_submit = submit.clone();
    let newer_submit = submit.clone();
    let effect_submit = submit.clone();
    let files = submit;
    let unavailable = computed(move || {
        model.with(|m| {
            m.loading
                || m.scope.is_none()
                || (m.overview_pending && matches!(m.presence, GitPresence::Unknown))
        })
    });
    let disabled = computed(move || blocked.get() || unavailable.get());

    // Clear paging edge guards once a read settles, and flush deferred
    // tab-refresh, jump-to-top, or edge-load requests once ready.
    effect(move || {
        let (
            is_repo,
            displays_repo,
            loading,
            has_error,
            has_older,
            log_offset,
            revision,
            log_len,
            scope,
            generation,
        ) = model.with(|m| {
            let view = m;
            (
                matches!(view.presence, GitPresence::Repository),
                view.displayed_repository(),
                view.loading,
                view.error.is_some(),
                view.log_has_older,
                view.log_offset,
                view.snapshot.as_ref().map(|s| s.revision),
                view.snapshot.as_ref().map_or(0, |s| s.value.log.len()),
                view.scope.clone(),
                view.generation,
            )
        });
        let _ = (revision, log_len);
        if !loading {
            asked_older.set(None);
            asked_newer.set(None);
        }
        if !displays_repo && active_tab.get_untracked() != GitTab::Changes {
            active_tab.set(GitTab::Changes);
            pending_log_refresh.set(false);
            want_older.set(false);
            want_newer.set(false);
        }
        if pending_scroll_top.get_untracked() && log_offset == 0 && !loading {
            pending_scroll_top.set(false);
            scrolled.set(false);
            want_newer.set(false);
            list_ref.scroll_to_offset(px(0.0), false);
        }
        if active_tab.get() != GitTab::Log || !is_repo || loading || blocked.get() {
            return;
        }
        let Some(scope) = scope else {
            return;
        };
        if pending_log_refresh.get_untracked() {
            pending_log_refresh.set(false);
            let _ = effect_submit(GitIntent {
                scope,
                generation,
                action: GitAction::Log(GitLogPage::Latest(LOG_PAGE)),
            });
            return;
        }
        if has_error {
            want_older.set(false);
            want_newer.set(false);
            return;
        }
        if want_older.get_untracked() && has_older {
            want_older.set(false);
            let next_skip = log_offset + log_len;
            asked_older.set(Some(next_skip));
            let _ = effect_submit(GitIntent {
                scope,
                generation,
                action: GitAction::Log(GitLogPage::Older {
                    skip: next_skip,
                    count: LOG_PAGE,
                }),
            });
        } else if want_newer.get_untracked() && log_offset > 0 {
            want_newer.set(false);
            let count = LOG_PAGE.min(log_offset);
            let prev_skip = log_offset - count;
            asked_newer.set(Some(prev_skip));
            let _ = effect_submit(GitIntent {
                scope,
                generation,
                action: GitAction::Log(GitLogPage::Newer {
                    skip: prev_skip,
                    count,
                }),
            });
        }
    });
    effect(move || {
        if requested.get().is_some() && active_tab.get_untracked() != GitTab::Changes {
            active_tab.set(GitTab::Changes);
            pending_log_refresh.set(false);
            want_older.set(false);
            want_newer.set(false);
        }
    });

    let load_older = {
        let older_submit = older_submit.clone();
        move || {
            if active_tab.get_untracked() != GitTab::Log || blocked.get_untracked() {
                return;
            }
            let (loading, has_older, next_skip, scope, generation) = model.with_untracked(|m| {
                let view = m;
                (
                    view.loading,
                    view.log_has_older,
                    view.log_offset + view.snapshot.as_ref().map_or(0, |s| s.value.log.len()),
                    view.scope.clone(),
                    view.generation,
                )
            });
            if !has_older {
                want_older.set(false);
                return;
            }
            if loading {
                want_older.set(true);
                return;
            }
            if asked_older.get_untracked() == Some(next_skip) {
                return;
            }
            let Some(scope) = scope else {
                return;
            };
            want_older.set(false);
            asked_older.set(Some(next_skip));
            let _ = older_submit(GitIntent {
                scope,
                generation,
                action: GitAction::Log(GitLogPage::Older {
                    skip: next_skip,
                    count: LOG_PAGE,
                }),
            });
        }
    };
    let load_newer = {
        let newer_submit = newer_submit.clone();
        move || {
            if active_tab.get_untracked() != GitTab::Log || blocked.get_untracked() {
                return;
            }
            let (loading, log_offset, scope, generation) = model.with_untracked(|m| {
                let view = m;
                (
                    view.loading,
                    view.log_offset,
                    view.scope.clone(),
                    view.generation,
                )
            });
            if log_offset == 0 {
                want_newer.set(false);
                return;
            }
            if loading {
                want_newer.set(true);
                return;
            }
            let count = LOG_PAGE.min(log_offset);
            let prev_skip = log_offset - count;
            if asked_newer.get_untracked() == Some(prev_skip) {
                return;
            }
            let Some(scope) = scope else {
                return;
            };
            want_newer.set(false);
            asked_newer.set(Some(prev_skip));
            let _ = newer_submit(GitIntent {
                scope,
                generation,
                action: GitAction::Log(GitLogPage::Newer {
                    skip: prev_skip,
                    count,
                }),
            });
        }
    };
    let footer_load_older = load_older.clone();
    let overview_loading =
        computed(move || model.with(|m| m.overview_pending && m.displayed_status().is_none()));

    let changes_content = view()
        .px(px(dimension::FILE_TREE_INSET_X))
        .pb(px(space::SM))
        .gap(px(space::SM))
        .style_when(style::is_mobile_layout, |s| {
            s.px(px(space::MOBILE_PAGE_X))
                .pt(px(space::SM))
                .pb(move || px(safe_area().bottom.0.max(space::MOBILE_GROUP_GAP)))
                .gap(px(space::MOBILE_SECTION_GAP))
        })
        .child(when(
            move || {
                // Presence without a repository needs guidance,
                // and so does a repository that has none of its
                // own commits yet.
                (model.with(|m| m.cached_overview.is_none()) && !repository(&model))
                    || model.with(|m| m.setup_step().is_some())
                    || requested.get().is_some()
            },
            move || {
                start::body(
                    model,
                    requested,
                    copy,
                    drafts.clone(),
                    setup_submit.clone(),
                    open.clone(),
                )
            },
        ))
        .child(when(
            move || model.with(|m| m.displayed_status().is_some()),
            move || presentation::status(model, copy),
        ));
    let history_rows = computed(move || {
        model.with(|m| {
            let view = m;
            view.scope
                .as_ref()
                .zip(view.snapshot.as_ref())
                .map(|(scope, snapshot)| {
                    let len = snapshot.value.log.len();
                    snapshot
                        .value
                        .log
                        .iter()
                        .enumerate()
                        .map(|(index, commit)| {
                            (
                                scope.clone(),
                                view.generation,
                                GitCommitTarget {
                                    service: snapshot.service.clone(),
                                    workspace: snapshot.workspace.clone(),
                                    repository: snapshot.repository.clone(),
                                    commit: commit.clone(),
                                    range_base: None,
                                },
                                index > 0 || view.log_offset > 0,
                                index + 1 < len || view.log_has_older,
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let open_commit = tile.clone();
    let scroll_load_older = load_older.clone();
    let scroll_load_newer = load_newer.clone();
    let history_list = list(
        move || history_rows.with(Vec::len),
        move |position| {
            let history = history.clone();
            let open_commit = open_commit.clone();
            let bound =
                computed(move || history_rows.with(|rows| rows.get(position.index()).cloned()));
            view()
                .w_full()
                .min_w(px(0.0))
                .px(px(dimension::FILE_TREE_INSET_X))
                .style_when(style::is_mobile_layout, |s| {
                    s.px(px(space::MOBILE_PAGE_X))
                })
                .child(each(
                    move || bound.get().into_iter().collect::<Vec<_>>(),
                    |row| HistoryIdentity(row.0.clone(), row.2.clone()),
                    move |commit, _| {
                        let history = history.clone();
                        let open_commit = open_commit.clone();
                        let row = commit.get_untracked();
                        let identity = Rc::new(HistoryIdentity(row.0, row.2));
                        let enabled_identity = identity.clone();
                        let style_identity = identity.clone();
                        let row_unavailable = computed(move || {
                            unavailable.get()
                                || !model.with(|m| history_available(m, &style_identity))
                        });
                        let head_commit = move || head::is_head(model, &commit.get().2.commit.oid);
                        let selected =
                            move || model.with(|m| m.target.as_ref() == Some(&commit.get().2));
                        let totals = computed(move || {
                            model.with(|m| {
                                let git = m;
                                if git.scope.as_ref() != Some(&commit.get().0) || !selected() {
                                    return None;
                                }
                                commit_line_totals(git.changes.as_deref()?)
                            })
                        });
                        read_button()
                            .h(move || {
                                px(if style::is_mobile_layout() {
                                    dimension::MOBILE_ROW_TALL_HEIGHT
                                } else {
                                    HISTORY_ROW_HEIGHT
                                })
                            })
                            .flex_none()
                            .accessibility_label(move || {
                                let c = commit.get().2.commit;
                                Some(
                                    format!(
                                        "{} {} · {}",
                                        tr(copy, MessageId::GitViewCommit),
                                        c.oid,
                                        c.subject
                                    )
                                    .into(),
                                )
                            })
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(row_unavailable.get(), 1.0)
                                })
                                .text_color(move || {
                                    style::color(if row_unavailable.get() {
                                        style::ColorRole::Quiet
                                    } else {
                                        style::ColorRole::Text
                                    })
                                })
                            })
                            .disabled(move || {
                                disabled.get()
                                    || !model.with(|m| history_available(m, &enabled_identity))
                            })
                            .px(px(0.0))
                            .selected(selected)
                            .selected_style(|s| s.bg(AdaptiveColor::TRANSPARENT))
                            .focus_visible(|s| s.bg(style::tint(style::ColorRole::Focus, 0.15)))
                            .on_press(move || {
                                let row = commit.get_untracked();
                                let current = model.with_untracked(|m| m.clone());
                                if disabled.get_untracked()
                                    || row.0 != identity.0
                                    || row.2 != identity.1
                                    || row.1 != current.generation
                                    || !history_available(&current, &identity)
                                {
                                    return;
                                }
                                if let Some(open) = &open_commit {
                                    (open.0)(identity.0.clone(), Some(identity.1.clone()));
                                    return;
                                }
                                let _ = history(GitIntent {
                                    scope: identity.0.clone(),
                                    generation: current.generation,
                                    action: GitAction::Changes(identity.1.clone()),
                                });
                            })
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .w_full()
                                    .h_full()
                                    .min_w(px(0.0))
                                    .gap(px(space::SM))
                                    // The rail occupies its own gutter for the full row height.
                                    .child(
                                        view()
                                            .relative()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .w(px(RAIL_DOT))
                                            .h_full()
                                            .flex_none()
                                            .child(when(
                                                move || commit.get().3,
                                                move || rail_segment(false),
                                            ))
                                            .child(when(
                                                move || commit.get().4,
                                                move || rail_segment(true),
                                            ))
                                            .child(
                                                view()
                                                    .w(px(RAIL_DOT))
                                                    .h(px(RAIL_DOT))
                                                    .flex_none()
                                                    .rounded(px(RAIL_DOT / 2.0))
                                                    .border(px(1.5))
                                                    .border_color(move || {
                                                        style::color(if head_commit() {
                                                            style::ColorRole::Accent
                                                        } else {
                                                            style::ColorRole::Quiet
                                                        })
                                                    })
                                                    .bg(move || {
                                                        if head_commit() {
                                                            style::color(style::ColorRole::Accent)
                                                        } else {
                                                            style::color(style::ColorRole::Pane)
                                                        }
                                                    }),
                                            ),
                                    )
                                    // Keep the rail outside the card; each card shares the
                                    // same two baselines even when detail stats arrive later.
                                    .child(
                                        view()
                                            .flex_col()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .px(px(space::SM))
                                            .py(px(space::XS))
                                            .style_when(style::is_touch_layout, |s| {
                                                s.px(px(space::MD))
                                                    .py(px(space::SM))
                                                    .gap(px(space::XS))
                                            })
                                            .rounded(px(style::shape::CONTROL))
                                            .bg(style::wash_surface())
                                            .border(px(dimension::BORDER))
                                            .border_color(style::line_border())
                                            .style_when(selected, |s| {
                                                s.bg(style::color(style::ColorRole::SelectedRow))
                                                    .border_color(style::selection_border())
                                                    .shadow(style::selected_row_shadows())
                                                    .style_when(dark, |s| {
                                                        s.shadow(style::selected_row_shadows_for(
                                                            true,
                                                        ))
                                                    })
                                            })
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(space::XS))
                                                    .min_w(px(0.0))
                                                    .child(
                                                        text(move || {
                                                            commit.get().2.commit.subject.clone()
                                                        })
                                                        .style_when(style::is_touch_layout, |s| {
                                                            s.modern_type(typography::MOBILE_UI)
                                                        })
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .truncate(),
                                                    )
                                                    .child(when(head_commit, move || {
                                                        text(move || {
                                                            tr(copy, MessageId::GitHeadTag)
                                                        })
                                                        .modern_type(style::typography::SECONDARY)
                                                        .font_weight(style::weight::SELECTED_ROW)
                                                        .text_color(style::color(
                                                            style::ColorRole::Link,
                                                        ))
                                                        .px(px(space::XS))
                                                        .rounded(px(style::shape::BRANCH))
                                                        .bg(style::tile_surface())
                                                        .flex_none()
                                                    })),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .min_w(px(0.0))
                                                    .gap(px(space::XS))
                                                    .child(
                                                        text(move || {
                                                            let c = commit.get().2.commit;
                                                            format!(
                                                                "{} · {}",
                                                                c.author,
                                                                head::commit_time(
                                                                    copy,
                                                                    c.committed_at
                                                                )
                                                            )
                                                        })
                                                        .modern_secondary()
                                                        .style_when(style::is_touch_layout, |s| {
                                                            s.modern_type(typography::MOBILE_META)
                                                        })
                                                        .min_w(px(0.0))
                                                        .flex_1()
                                                        .truncate(),
                                                    )
                                                    .child(dynamic(move || {
                                                        totals.get().map(line_counts)
                                                    }))
                                                    .child(
                                                        text(move || {
                                                            head::short_oid(
                                                                &commit.get().2.commit.oid,
                                                            )
                                                        })
                                                        .modern_type(style::typography::SECONDARY)
                                                        .font_family("monospace")
                                                        .text_color(style::color(
                                                            style::ColorRole::Link,
                                                        ))
                                                        .tabular_nums()
                                                        .flex_none(),
                                                    ),
                                            ),
                                    ),
                            )
                    },
                ))
        },
    )
    .flex_1()
    .min_h(px(0.0))
    .min_w(px(0.0))
    .scrollbar(true)
    .focusable(true)
    .element_ref(&list_ref)
    .keys(move || {
        history_rows.with(|rows| {
            rows.iter()
                .map(|row| row.2.commit.oid.clone())
                .collect::<Vec<_>>()
        })
    })
    .content_padding_top(px(space::XS))
    .content_padding_bottom(px(space::SM))
    .estimated_item_size(px(HISTORY_ROW_HEIGHT))
    .load_more_threshold(1.5)
    .load_more_at_start_threshold(1.5)
    .on_load_more(load_older)
    .on_load_more_at_start(load_newer)
    .on_scroll(move |event: &nsh_core::element::ScrollEvent| {
        let offset = event.offset.y.0;
        let viewport = event.size.height.0;
        let content = event.content_size.height.0;
        let away = offset > HISTORY_ROW_HEIGHT * 1.5 || model.with_untracked(|m| m.log_offset > 0);
        if scrolled.get_untracked() != away {
            scrolled.set(away);
        }
        if viewport > 0.0 && content > 0.0 {
            let threshold = (viewport * 1.5).max(HISTORY_ROW_HEIGHT * 10.0);
            if content - viewport - offset <= threshold {
                scroll_load_older();
            } else {
                want_older.set(false);
                if offset <= threshold {
                    scroll_load_newer();
                } else {
                    want_newer.set(false);
                }
            }
        }
    })
    .footer(
        view()
            .w_full()
            .px(px(dimension::FILE_TREE_INSET_X))
            .py(px(space::XS))
            .style_when(style::is_mobile_layout, |s| {
                s.px(px(space::MOBILE_PAGE_X))
                    .pt(px(space::SM))
                    .pb(move || px(safe_area().bottom.0.max(space::MOBILE_GROUP_GAP)))
            })
            .style_when(move || !model.with(|m| m.log_has_older), |s| s.hidden())
            .child(
                octarium_ui_kit::button::labeled_button(
                    octarium_ui_kit::button::ButtonTone::Ghost,
                    octarium_ui_kit::button::ButtonSize::Compact,
                    "arrow-down",
                )
                .w_full()
                .justify_center()
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(unavailable.get(), 1.0))
                })
                .disabled(move || disabled.get())
                .accessibility_label(move || {
                    Some(
                        tr(
                            copy,
                            if model.with(|m| m.loading) {
                                MessageId::GitLoadingOlder
                            } else {
                                MessageId::GitLoadOlder
                            },
                        )
                        .into(),
                    )
                })
                .on_press(footer_load_older)
                .child(text(move || {
                    tr(
                        copy,
                        if model.with(|m| m.loading) {
                            MessageId::GitLoadingOlder
                        } else {
                            MessageId::GitLoadOlder
                        },
                    )
                })),
            ),
    );
    let commit_content = commit_detail(model, files, disabled, copy, None, None);
    let make_toolbar_actions = {
        let form = requested;
        let tile = tile.clone();
        let open_beside = open_beside.clone();
        let feedback = beside_feedback.clone();
        let refresh = refresh.clone();
        move |is_mobile: bool| {
            let worktree = form;
            let remote = form;
            let tile_ext = tile.clone();
            let tile_graph = tile.clone();
            let open_beside = open_beside.clone();
            let feedback = feedback.clone();
            let refresh = refresh.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(if is_mobile {
                    space::MOBILE_TOOLBAR_GAP
                } else {
                    space::XXS
                }))
                .child(when(move || displayed_repository(&model), {
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(if is_mobile { space::XS } else { space::XXS }))
                            .child(
                                tiled::icon_action(
                                    "worktree",
                                    copy,
                                    MessageId::GitSetupWorktreeTitle,
                                )
                                // A linked worktree needs a commit to branch from.
                                .disabled(move || !repository(&model) || model.with(|m| m.unborn()))
                                .selected(move || worktree.get() == Some(SetupStep::Worktree))
                                .on_press(move || {
                                    if !model.with_untracked(|m| {
                                        matches!(m.presence, GitPresence::Repository)
                                    }) {
                                        return;
                                    }
                                    worktree.set(
                                        if worktree.get_untracked() == Some(SetupStep::Worktree) {
                                            None
                                        } else {
                                            Some(SetupStep::Worktree)
                                        },
                                    );
                                }),
                            )
                            .child(
                                tiled::icon_action("globe", copy, MessageId::GitSetupRemoteTitle)
                                    .disabled(move || !repository(&model))
                                    .selected(move || remote.get() == Some(SetupStep::Remote))
                                    .on_press(move || {
                                        if !model.with_untracked(|m| {
                                            matches!(m.presence, GitPresence::Repository)
                                        }) {
                                            return;
                                        }
                                        remote.set(
                                            if remote.get_untracked() == Some(SetupStep::Remote) {
                                                None
                                            } else {
                                                Some(SetupStep::Remote)
                                            },
                                        );
                                    }),
                            )
                    }
                }))
                .child(when(move || displayed_repository(&model), {
                    let tile = tile_ext;
                    let open_beside = open_beside.clone();
                    let feedback = feedback.clone();
                    move || {
                        let tile = tile.clone();
                        let open_beside = open_beside.clone();
                        let feedback = feedback.clone();
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(if is_mobile { space::XS } else { space::XXS }))
                            .child(
                                tiled::icon_action(
                                    "external-link",
                                    copy,
                                    MessageId::GitOpenGitWindow,
                                )
                                .disabled(move || disabled.get())
                                .on_press(move || {
                                    if disabled.get_untracked() {
                                        return;
                                    }
                                    if let Some((open, scope)) = tile
                                        .as_ref()
                                        .zip(model.with_untracked(|m| m.scope.clone()))
                                    {
                                        (open.0)(scope, None);
                                    }
                                }),
                            )
                            .child(when(
                                move || !is_mobile,
                                move || {
                                    let open_beside = open_beside.clone();
                                    let feedback = feedback.clone();
                                    tiled::icon_action("columns-2", copy, MessageId::GitOpenBeside)
                                        .disabled(move || disabled.get())
                                        .on_press(move || {
                                            if disabled.get_untracked() {
                                                return;
                                            }
                                            if let Some((beside, scope)) = open_beside
                                                .as_ref()
                                                .zip(model.with_untracked(|m| m.scope.clone()))
                                                && let Err(error) = (beside.0)(scope, None)
                                                && let Some(feedback) = &feedback
                                            {
                                                (feedback.0)(error, FeedbackLevel::Error);
                                            }
                                        })
                                },
                            ))
                    }
                }))
                .child(
                    style::press_feedback(
                        nsh_base::button()
                            .flex_none()
                            .w(px(dimension::DENSE_CONTROL_HEIGHT))
                            .h(px(dimension::DENSE_CONTROL_HEIGHT))
                            .style_when(style::is_touch_layout, |s| {
                                s.w(|| px(style::mobile_touch_target()))
                                    .h(|| px(style::mobile_touch_target()))
                                    .rounded(px(style::shape::MOBILE_CONTROL))
                            })
                            .items_center()
                            .justify_center()
                            .rounded(px(style::shape::CONTROL))
                            .text_color(style::color(ColorRole::Muted))
                            .hover(|s| {
                                s.bg(style::wash_surface())
                                    .text_color(style::color(ColorRole::Text))
                            })
                            .active(|s| s.bg(style::raised_surface()))
                            .focus_visible(|s| {
                                s.outline(px(dimension::FOCUS_RING))
                                    .outline_color(style::color(ColorRole::Focus))
                            })
                            .accessibility_label(move || Some(tr(copy, MessageId::GitRefresh).into()))
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(unavailable.get(), 1.0))
                            })
                            .disabled(move || disabled.get())
                            .on_press(move || {
                                if disabled.get_untracked() {
                                    return;
                                }
                                let view = model.with_untracked(|m| m.clone());
                                if let Some(scope) = view.scope {
                                    // Presence and history are separate reads; a
                                    // missing repository must not submit a history
                                    // read that can only fail.
                                    let action = if matches!(view.presence, GitPresence::Repository) {
                                        GitAction::Observe
                                    } else {
                                        GitAction::Probe
                                    };
                                    let _ = refresh(GitIntent {
                                        scope,
                                        generation: view.generation,
                                        action,
                                    });
                                }
                            })
                            .child(
                                style::adaptive_icon(
                                    "refresh-cw",
                                    dimension::GIT_TOOLBAR_ICON,
                                    dimension::MOBILE_ICON_MD,
                                )
                                .style_when(
                                    move || {
                                        model.with(|m| m.loading || m.overview_pending)
                                            && style::animations_active()
                                    },
                                    |s| s.animate_spin(),
                                )
                                .accessibility_elements_hidden(true),
                            ),
                        style::motion::ICON_PRESS_SCALE,
                    ),
                )
                .child(when(
                    move || has_tile && displayed_repository(&model),
                    move || {
                        let tile = tile_graph.clone();
                        tiled::icon_action("git-branch", copy, MessageId::GitTileGraph)
                            .text_color(style::color(ColorRole::Link))
                            .disabled(move || !repository(&model))
                            .on_press(move || {
                                if !model
                                    .with_untracked(|m| matches!(m.presence, GitPresence::Repository))
                                {
                                    return;
                                }
                                if let Some((open, scope)) = tile
                                    .as_ref()
                                    .zip(model.with_untracked(|m| m.scope.clone()))
                                {
                                    (open.0)(scope, None);
                                }
                            })
                    },
                ))
        }
    };
    let desktop_actions = make_toolbar_actions.clone();
    let mobile_actions = make_toolbar_actions;
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .style_when(move || !visible.get(), |s| s.hidden())
        // C60: no separate "Git" title row; a quiet toolbar with the refresh.
        .child(
            view()
                .flex_col()
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .min_h(px(dimension::CONTROL_HEIGHT))
                        .style_when(style::is_mobile_layout, |s| {
                            s.px(px(space::MOBILE_PAGE_X))
                                .pt(px(space::MOBILE_SECTION_GAP))
                                .pb(px(space::XS))
                                .gap(px(space::SM))
                        })
                        .px(px(dimension::INSPECTOR_HEADER_INSET_X))
                        .gap(px(space::XS))
                        .child(when(
                            move || displayed_repository(&model),
                            move || {
                                style::adaptive_icon(
                                    "git-branch",
                                    dimension::ICON,
                                    dimension::MOBILE_ICON_MD,
                                )
                                .text_color(style::color(style::ColorRole::Link))
                            },
                        ))
                        .child(
                            text(move || {
                                if displayed_repository(&model) {
                                    head::title(model, copy)
                                } else {
                                    tr(copy, MessageId::GitLocalOnly)
                                }
                            })
                            .modern_type(style::typography::UI)
                            .style_when(style::is_mobile_layout, |s| {
                                s.modern_type(typography::MOBILE_UI)
                            })
                            .font_weight(style::weight::EMPHASIS)
                            .text_color(style::color(style::ColorRole::Text))
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate(),
                        )
                        .child(when(
                            move || !style::is_mobile_layout(),
                            move || desktop_actions(false),
                        )),
                )
                .child(when(
                    move || displayed_repository(&model),
                    move || {
                        text(move || head::detail(model, copy))
                            .modern_secondary()
                            .style_when(style::is_mobile_layout, |s| {
                                s.modern_type(typography::MOBILE_META)
                                    .px(px(space::MOBILE_PAGE_X))
                                    .pl(px(space::MOBILE_PAGE_X
                                        + dimension::MOBILE_ICON_MD
                                        + space::SM))
                                    .pb(px(space::SM))
                            })
                            .text_color(style::color(style::ColorRole::Quiet))
                            .truncate()
                            .min_w(px(0.0))
                            .px(px(dimension::INSPECTOR_HEADER_INSET_X))
                            .pb(px(space::SM))
                            .pl(px(dimension::INSPECTOR_HEADER_INSET_X
                                + dimension::ICON
                                + space::XS))
                    },
                ))
                .child(when(style::is_mobile_layout, move || {
                    style::quiet_scroll_x()
                        .flex_none()
                        .w_full()
                        .min_w(px(0.0))
                        .px(px(space::MOBILE_PAGE_X))
                        .pb(px(space::MOBILE_SECTION_GAP))
                        .child(mobile_actions(true))
                }))
                .child(when(move || displayed_repository(&model), {
                    let tab_submit = tab_submit.clone();
                    let back_submit = back_submit.clone();
                    let tab_list_ref = list_ref;
                    let back_list_ref = list_ref;
                    move || {
                        let tab_submit = tab_submit.clone();
                        let back_submit = back_submit.clone();
                        let tab_list_ref = tab_list_ref;
                        let back_list_ref = back_list_ref;
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .px(px(dimension::INSPECTOR_HEADER_INSET_X))
                            .pb(px(space::SM))
                            .style_when(style::is_mobile_layout, |s| {
                                s.px(px(space::MOBILE_PAGE_X))
                                    .pb(px(space::MOBILE_SECTION_GAP))
                            })
                            .child(
                                octarium_ui_kit::control::segmented_track()
                                    .gap(px(dimension::SEGMENTED_GROUP_GAP))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .style_when(
                                        move || !style::is_mobile_layout(),
                                        |s| {
                                            s.max_w(move || {
                                                px(dimension::GIT_SIDEBAR_SELECTOR_WIDTH
                                                    * tab_type().size
                                                    / typography::TAB.size)
                                            })
                                        },
                                    )
                                    .p(px(style::space::XXS))
                                    .child(
                                        compact_git_segment("files")
                                            .selected(move || active_tab.get() == GitTab::Changes)
                                            .style_when(
                                                move || active_tab.get() == GitTab::Changes,
                                                |s| {
                                                    s.shadow(style::selected_row_shadows())
                                                        .style_when(dark, |s| {
                                                            s.shadow(
                                                                style::selected_row_shadows_for(
                                                                    true,
                                                                ),
                                                            )
                                                        })
                                                },
                                            )
                                            .disabled_style(|s| s.opacity(1.0))
                                            .disabled(move || blocked.get())
                                            .accessibility_label(move || {
                                                Some(tr(copy, MessageId::GitTabChanges).into())
                                            })
                                            .on_press(move || {
                                                if !blocked.get_untracked() {
                                                    active_tab.set(GitTab::Changes);
                                                    pending_log_refresh.set(false);
                                                }
                                            })
                                            .child(
                                                text(move || tr(copy, MessageId::GitTabChanges))
                                                    .truncate(),
                                            ),
                                    )
                                    .child(
                                        compact_git_segment("clock")
                                            .selected(move || active_tab.get() == GitTab::Log)
                                            .style_when(
                                                move || active_tab.get() == GitTab::Log,
                                                |s| {
                                                    s.shadow(style::selected_row_shadows())
                                                        .style_when(dark, |s| {
                                                            s.shadow(
                                                                style::selected_row_shadows_for(
                                                                    true,
                                                                ),
                                                            )
                                                        })
                                                },
                                            )
                                            .disabled_style(|s| s.opacity(1.0))
                                            .disabled(move || blocked.get())
                                            .accessibility_label(move || {
                                                Some(tr(copy, MessageId::GitLog).into())
                                            })
                                            .on_press(move || {
                                                if blocked.get_untracked()
                                                    || active_tab.get_untracked() == GitTab::Log
                                                {
                                                    return;
                                                }
                                                active_tab.set(GitTab::Log);
                                                scrolled.set(false);
                                                want_older.set(false);
                                                want_newer.set(false);
                                                pending_scroll_top.set(true);
                                                tab_list_ref.scroll_to_offset(px(0.0), false);
                                                let ready = model.with_untracked(|m| {
                                                    let view = m;
                                                    (matches!(
                                                        view.presence,
                                                        GitPresence::Repository
                                                    ) && !view.loading)
                                                        .then(|| {
                                                            view.scope
                                                                .clone()
                                                                .map(|s| (s, view.generation))
                                                        })
                                                });
                                                if let Some(Some((scope, generation))) = ready {
                                                    pending_log_refresh.set(false);
                                                    asked_older.set(None);
                                                    asked_newer.set(None);
                                                    let _ = tab_submit(GitIntent {
                                                        scope,
                                                        generation,
                                                        action: GitAction::Log(GitLogPage::Latest(
                                                            LOG_PAGE,
                                                        )),
                                                    });
                                                } else {
                                                    pending_log_refresh.set(true);
                                                }
                                            })
                                            .child(
                                                text(move || tr(copy, MessageId::GitLog))
                                                    .truncate(),
                                            ),
                                    ),
                            )
                            .child(when(
                                move || {
                                    active_tab.get() == GitTab::Log
                                        && (scrolled.get() || model.with(|m| m.log_offset > 0))
                                },
                                {
                                    let back_submit = back_submit.clone();
                                    move || {
                                        let back_submit = back_submit.clone();
                                        view().flex_row().justify_end().child(
                                            octarium_ui_kit::button::labeled_button(
                                                octarium_ui_kit::button::ButtonTone::Ghost,
                                                octarium_ui_kit::button::ButtonSize::Compact,
                                                "arrow-up",
                                            )
                                            .modern_type(typography::TAB)
                                            .text_color(style::color(ColorRole::Link))
                                            .disabled_style(|s| s.opacity(1.0))
                                            .disabled(move || blocked.get())
                                            .accessibility_label(move || {
                                                Some(tr(copy, MessageId::GitBackToLatest).into())
                                            })
                                            .on_press(move || {
                                                if blocked.get_untracked() {
                                                    return;
                                                }
                                                scrolled.set(false);
                                                want_older.set(false);
                                                want_newer.set(false);
                                                pending_scroll_top.set(true);
                                                back_list_ref.scroll_to_offset(px(0.0), false);
                                                let ready = model.with_untracked(|m| {
                                                    let view = m;
                                                    (matches!(
                                                        view.presence,
                                                        GitPresence::Repository
                                                    ) && !view.loading)
                                                        .then(|| {
                                                            view.scope
                                                                .clone()
                                                                .map(|s| (s, view.generation))
                                                        })
                                                });
                                                if let Some(Some((scope, generation))) = ready {
                                                    pending_log_refresh.set(false);
                                                    asked_older.set(None);
                                                    asked_newer.set(None);
                                                    let _ = back_submit(GitIntent {
                                                        scope,
                                                        generation,
                                                        action: GitAction::Log(GitLogPage::Latest(
                                                            LOG_PAGE,
                                                        )),
                                                    });
                                                } else {
                                                    pending_log_refresh.set(true);
                                                }
                                            })
                                            .child(
                                                text(move || tr(copy, MessageId::GitBackToLatest))
                                                    .truncate(),
                                            ),
                                        )
                                    }
                                },
                            ))
                    }
                })),
        )
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .overflow_hidden()
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .style_when(
                            move || {
                                displayed_repository(&model) && active_tab.get() != GitTab::Changes
                            },
                            |s| s.hidden(),
                        )
                        .child(when(
                            move || overview_loading.get(),
                            move || {
                                octarium_ui_kit::surface::loading_state(move || {
                                    tr(copy, MessageId::GitLoading)
                                })
                            },
                        ))
                        .child(
                            style::quiet_scroll()
                                .flex_1()
                                .min_h(px(0.0))
                                .style_when(move || overview_loading.get(), |s| s.hidden())
                                .child(changes_content),
                        ),
                )
                .child(
                    view()
                        .relative()
                        .flex_1()
                        .min_h(px(0.0))
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .style_when(
                            move || {
                                !displayed_repository(&model) || active_tab.get() != GitTab::Log
                            },
                            |s| s.hidden(),
                        )
                        .on_layout(move |frame: &Bounds<Points>| {
                            if history_body_size.get_untracked() != frame.size {
                                history_body_size.set(frame.size);
                            }
                        })
                        .child(
                            view()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .top(px(0.0))
                                .h(move || px(history_split.get().bounds[1]))
                                .flex_col()
                                .overflow_hidden()
                                .child(history_list),
                        )
                        .child(
                            view()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .top(move || {
                                    let layout = history_split.get();
                                    px(layout.bounds[1] + layout.bounds[3])
                                })
                                .bottom(px(0.0))
                                .flex_col()
                                .overflow_hidden()
                                .style_when(
                                    move || has_tile || model.with(|m| m.target.is_none()),
                                    |s| s.hidden(),
                                )
                                .child(
                                    style::quiet_scroll()
                                        .flex_1()
                                        .min_h(px(0.0))
                                        .child(commit_content),
                                ),
                        )
                        .child(when(
                            move || !has_tile && model.with(|m| m.target.is_some()),
                            move || {
                                octarium_ui_surface::frame::hairline_splitter(
                                    nsh_core::geometry::Axis::Vertical,
                                    history_split,
                                    blocked,
                                    move || tr(copy, MessageId::WorkspaceResizePane),
                                    move || preferred_history_height.set(None),
                                    move |ratio| {
                                        let available = history_split.get_untracked().available;
                                        let min = 96.0_f32.min(available * 0.5);
                                        preferred_history_height.set(Some(
                                            (ratio * available).clamp(min, available - min),
                                        ));
                                    },
                                )
                            },
                        )),
                ),
        )
}

struct AttachedCommit {
    summary: AnyElement,
    header: patch_view::PatchHeader,
}

fn commit_detail(
    model: Prop<GitView>,
    files: Submit,
    disabled: Memo<bool>,
    copy: GitCopy,
    maximized: Option<Memo<bool>>,
    attached: Option<AttachedCommit>,
) -> impl IntoElement {
    let preview = attached.is_some();
    let (summary, header) = attached.map_or((None, None), |attached| {
        (Some(attached.summary), Some(attached.header))
    });
    let ready = header.as_ref().map(|header| header.ready);
    let unavailable = computed(move || model.with(|m| m.loading || m.scope.is_none()));
    let retry_diff = files.clone();
    let show_files = signal(true);
    let flat = signal(false);
    let file_query = signal(String::new());
    let folded = signal(std::collections::BTreeSet::<String>::new());
    let commit_file_rows = computed(move || {
        if ready.is_some_and(|ready| !ready.get()) {
            return Vec::new();
        }
        model.with(|m| {
            m.scope
                .as_ref()
                .zip(m.target.as_ref())
                .zip(m.changes.as_ref())
                .map(|((scope, target), changes)| {
                    let needle = file_query.get().to_lowercase();
                    changes::rows_with_mode(
                        &changes.files,
                        &changes.lines,
                        &folded.get(),
                        flat.get() || !needle.is_empty(),
                    )
                    .into_iter()
                    .filter(|row| needle.is_empty() || row.key.to_lowercase().contains(&needle))
                    .map(|row| (scope.clone(), m.generation, target.clone(), row))
                    .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let tree = list(
        move || commit_file_rows.with(Vec::len),
        move |position| {
            let files = files.clone();
            let folded = folded;
            let bound =
                computed(move || commit_file_rows.with(|rows| rows.get(position.index()).cloned()));
            view().w_full().min_w(px(0.0)).child(each(
                move || bound.get().into_iter().collect::<Vec<_>>(),
                |row| {
                    ChangeIdentity(
                        HistoryIdentity(row.0.clone(), row.2.clone()),
                        row.3.key.clone(),
                    )
                },
                move |row, _| {
                    let files = files.clone();
                    let folded = folded;
                    let expanded = move || row.with(|entry| entry.3.expanded);
                    let (scope, target, key) =
                        row.with(|entry| (entry.0.clone(), entry.2.clone(), entry.3.key.clone()));
                    let identity = Rc::new(HistoryIdentity(scope.clone(), target.clone()));
                    let available = {
                        let identity = identity.clone();
                        move || {
                            let index = row.with(|entry| entry.3.file);
                            let candidate = index.and_then(|index| {
                                model.with(|m| {
                                    m.changes
                                        .as_ref()
                                        .and_then(|changes| changes.files.get(index).cloned())
                                })
                            });
                            candidate.is_some_and(|candidate| {
                                model.with(|m| {
                                    file_available(m, &FileIdentity((*identity).clone(), candidate))
                                })
                            })
                        }
                    };
                    let available = Rc::new(available);
                    let enabled = available.clone();
                    let style_enabled = available.clone();
                    let label = key.clone();
                    let diff_key = key.clone();
                    let is_selected = computed(move || {
                        row.with(|entry| {
                            !entry.3.directory
                                && model.with(|m| {
                                    m.diff.as_ref().is_some_and(|diff| {
                                        diff.file.path.as_bytes() == diff_key.as_bytes()
                                    })
                                })
                        })
                    });

                    view()
                        .flex_row()
                        .items_center()
                        .min_w(px(0.0))
                        .h(move || {
                            px(if style::is_mobile_layout() {
                                dimension::MOBILE_ROW_HEIGHT
                            } else {
                                dimension::FILE_TREE_ROW_HEIGHT
                            })
                        })
                        .child(dynamic(move || style::git_tree_guides(row.get().3.depth)))
                        .child(
                            style::files_tree_row()
                                .flex_1()
                                .min_w(px(0.0))
                                .style_when(
                                    move || is_selected.get(),
                                    |s| {
                                        s.bg(style::color(ColorRole::Selection))
                                            .text_color(style::color(ColorRole::Text))
                                            .font_weight(style::weight::SELECTED_ROW)
                                    },
                                )
                                .hover(move |s| {
                                    s.bg(move || {
                                        if is_selected.get() {
                                            style::color(ColorRole::Selection).into()
                                        } else {
                                            style::wash_surface()
                                        }
                                    })
                                })
                                .role(AccessibilityRole::Button)
                                .accessibility_state(move || {
                                    let entry = row.get();
                                    nsh_core::AccessibilityState {
                                        selected: is_selected.get(),
                                        expanded: entry.3.directory.then_some(entry.3.expanded),
                                        ..nsh_core::AccessibilityState::default()
                                    }
                                })
                                .label(move || {
                                    let entry = row.get();
                                    match entry.3.change {
                                        Some(change) if !entry.3.directory => format!(
                                            "{} · {}",
                                            tr(copy, status::change_label(change)),
                                            entry.3.key
                                        ),
                                        _ => entry.3.key,
                                    }
                                })
                                .disabled_style(move |s| {
                                    s.opacity(move || {
                                        let directory = row.with(|entry| entry.3.directory);
                                        style::availability_opacity(
                                            unavailable.get() || (!directory && !style_enabled()),
                                            1.0,
                                        )
                                    })
                                })
                                .disabled(move || {
                                    disabled.get()
                                        || (row.with(|entry| !entry.3.directory) && !enabled())
                                })
                                .on_press({
                                    let files = files.clone();
                                    let label = label.clone();
                                    move || {
                                        if disabled.get_untracked() {
                                            return;
                                        }
                                        let current_row = row.get_untracked();
                                        let entry = &current_row.3;
                                        if entry.directory {
                                            let key = label.clone();
                                            let mut next = folded.get_untracked();
                                            if !next.remove(&key) {
                                                next.insert(key);
                                            }
                                            folded.set(next);
                                            return;
                                        }
                                        let current = model.with_untracked(|m| m.clone());
                                        let Some(candidate) = entry.file.and_then(|index| {
                                            current.changes.as_ref().and_then(|changes| {
                                                changes.files.get(index).cloned()
                                            })
                                        }) else {
                                            return;
                                        };
                                        let scope = current_row.0.clone();
                                        let target = current_row.2.clone();
                                        if current.scope.as_ref() != Some(&scope)
                                            || current.target.as_ref() != Some(&target)
                                            || !file_available(
                                                &current,
                                                &FileIdentity(
                                                    HistoryIdentity(scope.clone(), target.clone()),
                                                    candidate.clone(),
                                                ),
                                            )
                                        {
                                            return;
                                        }
                                        let _ = files(GitIntent {
                                            scope: scope.clone(),
                                            generation: current.generation,
                                            action: GitAction::Diff(
                                                target.clone(),
                                                candidate,
                                                current.diff_ignores_whitespace,
                                            ),
                                        });
                                    }
                                })
                                .child(style::tree_disclosure_slot().child(when(
                                    move || row.with(|entry| entry.3.directory),
                                    move || style::tree_disclosure_chevron(expanded),
                                )))
                                .child(when(
                                    move || row.with(|entry| entry.3.directory),
                                    move || {
                                        folder_icon_for(
                                            move || row.with(|entry| entry.3.name.clone()),
                                            expanded,
                                        )
                                    },
                                ))
                                .child(when(
                                    move || row.with(|entry| !entry.3.directory),
                                    move || {
                                        changed_file_icon_for(move || {
                                            row.with(|entry| entry.3.name.clone())
                                        })
                                    },
                                ))
                                .child(
                                    text(move || row.with(|entry| entry.3.name.clone()))
                                        .text_color(style::color(ColorRole::Text))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate(),
                                )
                                .child(when(
                                    move || row.with(|entry| entry.3.lines.is_some()),
                                    move || {
                                        reactive_line_counts(move || {
                                            row.with(|entry| entry.3.lines)
                                        })
                                    },
                                )),
                        )
                },
            ))
        },
    )
    .viewport(ListViewport::Parent)
    .estimated_item_size(px(dimension::FILE_TREE_ROW_HEIGHT))
    .w_full()
    .min_w(px(0.0))
    .keys(move || {
        commit_file_rows.with(|rows| {
            rows.iter()
                .map(|row| {
                    ChangeIdentity(
                        HistoryIdentity(row.0.clone(), row.2.clone()),
                        row.3.key.clone(),
                    )
                })
                .collect::<Vec<_>>()
        })
    });
    let (toolbar, patch, has_diff) =
        patch_view::patch_parts(model, copy, maximized, retry_diff, show_files, header, None);
    let diff = octarium_ui_kit::surface::code_box()
        .bg(style::wash_surface())
        .border_color(style::line_border())
        .rounded(px(style::shape::DRAWER_GROUP))
        .style_when(move || !preview && !has_diff.get(), |s| s.hidden());
    let diff = if preview {
        diff.flex_1()
            .min_h(px(0.0))
            .rounded(px(0.0))
            .p(px(0.0))
            .child(
                toolbar
                    .px(px(space::SM))
                    .py(px(space::XS))
                    .border_b(px(dimension::BORDER))
                    .border_color(style::line_border()),
            )
            .child(
                style::quiet_scroll().flex_1().min_h(px(0.0)).child(
                    patch
                        .px(px(space::SM))
                        .style_when(move || !has_diff.get(), |s| s.hidden()),
                ),
            )
    } else {
        // The card takes the column's whole height, so a short diff never leaves
        // the pane empty below it; the diff scrolls inside the card.
        diff.flex_1()
            .min_h(px(0.0))
            .gap(px(space::XS))
            .child(toolbar)
            .child(style::quiet_scroll().flex_1().min_h(px(0.0)).child(patch))
    };
    if maximized.is_some() {
        let body_width = signal(0.0_f32);
        let field_height = git_field_height();
        let stacked = computed(move || body_width.get() < dimension::GIT_DETAIL_STACK_AT);
        let filter = git_search_field(
            nsh_base::input()
                .focus(|s| s.border_color(style::color(ColorRole::Focus)))
                .label(move || tr(copy, MessageId::GitFilterFiles))
                .placeholder(move || tr(copy, MessageId::GitFilterFiles))
                .value(move || file_query.get())
                .on_change(move |query: &str| file_query.set(query.to_owned())),
        )
        .flex_1();
        view()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .px(px(space::MD))
            .pb(px(space::MD))
            .gap(px(space::SM))
            .style_when(move || preview, |s| s.p(px(0.0)).gap(px(0.0)))
            .on_layout(move |frame: &Bounds<Points>| body_width.set(frame.size.width.0))
            .style_when(move || stacked.get(), |s| s.flex_col())
            .child(
                view()
                    .test_id("git-detail-files")
                    .flex_col()
                    .flex_none()
                    .min_h(px(0.0))
                    .w(move || {
                        if stacked.get() {
                            px(
                                (body_width.get() - if preview { 0.0 } else { space::MD * 2.0 })
                                    .max(0.0),
                            )
                        } else if preview {
                            px((body_width.get() * 0.36).clamp(160.0, 300.0))
                        } else {
                            px((body_width.get() * 0.28).clamp(
                                dimension::GIT_FILES_RAIL_MIN,
                                dimension::GIT_FILES_RAIL_MAX,
                            ))
                        }
                    })
                    .style_when(
                        move || stacked.get(),
                        |s| {
                            s.h(move || {
                                let rows = commit_file_rows.with(|rows| rows.len().max(1));
                                px((field_height()
                                    + (space::SM + dimension::BORDER) * 2.0
                                    + dimension::FILE_TREE_ROW_HEIGHT * rows as f32)
                                    .min(dimension::GIT_FILES_STACK_HEIGHT)
                                    + if preview { 76.0 } else { 0.0 })
                            })
                        },
                    )
                    .style_when(move || !preview && !show_files.get(), |s| s.hidden())
                    .bg(style::wash_surface())
                    .rounded(px(style::shape::DRAWER_GROUP))
                    .border(px(dimension::BORDER))
                    .border_color(style::line_border())
                    .p(px(space::SM))
                    .style_when(move || preview, |s| s.rounded(px(0.0)))
                    .child(
                        style::quiet_scroll().min_h(px(0.0)).flex_1().child(
                            view().flex_col().min_w(px(0.0)).children(summary).child(
                                view()
                                    .flex_col()
                                    .min_w(px(0.0))
                                    .style_when(
                                        move || {
                                            !show_files.get()
                                                || ready.is_some_and(|ready| !ready.get())
                                        },
                                        |s| s.hidden(),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(space::XS))
                                            .child(filter)
                                            .child(
                                                tiled::icon_action(
                                                    "list",
                                                    copy,
                                                    MessageId::GitFlatFiles,
                                                )
                                                .selected(move || flat.get())
                                                .on_press(move || flat.update(|v| *v = !*v)),
                                            ),
                                    )
                                    .child(tree),
                            ),
                        ),
                    ),
            )
            .child(
                view()
                    .test_id("git-detail-patch")
                    .flex_col()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex_1()
                    .child(diff)
                    .into_element(),
            )
            .into_element()
    } else {
        view()
            .px(px(dimension::FILE_TREE_INSET_X))
            .gap(px(space::XS))
            .child(tree)
            .child(diff)
            .into_element()
    }
}

fn commit_line_totals(
    changes: &octarium_api::git::GitCommitChanges,
) -> Option<octarium_api::git::GitLineStats> {
    changes
        .lines
        .iter()
        .flatten()
        .copied()
        .reduce(|a, b| octarium_api::git::GitLineStats {
            added: a.added.saturating_add(b.added),
            removed: a.removed.saturating_add(b.removed),
        })
}

fn line_counts(lines: octarium_api::git::GitLineStats) -> impl IntoElement {
    reactive_line_counts(move || Some(lines))
}

fn reactive_line_counts(
    lines: impl Fn() -> Option<octarium_api::git::GitLineStats> + Copy + 'static,
) -> impl IntoElement {
    // Line totals sit beside names and secondary metadata, so they carry that
    // same type role instead of inheriting whatever the row happens to use.
    let value = move || lines().unwrap_or_default();
    view()
        .flex_row()
        .gap(px(space::XS))
        .flex_none()
        .child(
            text(move || format!("+{}", value().added))
                .modern_type(style::typography::SECONDARY)
                .tabular_nums()
                .text_color(style::color(style::ColorRole::GitAdded)),
        )
        .child(
            text(move || format!("−{}", value().removed))
                .modern_type(style::typography::SECONDARY)
                .tabular_nums()
                .text_color(style::color(style::ColorRole::GitDeleted)),
        )
}

fn rail_segment(lower: bool) -> impl IntoElement {
    view()
        .absolute()
        .top(move || {
            let h = if style::is_mobile_layout() {
                dimension::MOBILE_ROW_TALL_HEIGHT
            } else {
                HISTORY_ROW_HEIGHT
            };
            px(if lower { h / 2.0 } else { 0.0 })
        })
        .left(px((RAIL_DOT - dimension::BORDER) / 2.0))
        .w(px(dimension::BORDER))
        .h(move || {
            let h = if style::is_mobile_layout() {
                dimension::MOBILE_ROW_TALL_HEIGHT
            } else {
                HISTORY_ROW_HEIGHT
            };
            px(h / 2.0)
        })
        .pointer_events(nsh_core::PointerEvents::None)
        .bg(style::line_border())
}

fn read_button() -> nsh_base::ButtonElement {
    use octarium_ui_kit::button::{ButtonSize, ButtonTone, button};

    button(ButtonTone::Ghost, ButtonSize::Default)
        .w_full()
        .min_w(px(0.0))
        .modern_type(style::typography::TAB)
        .text_color(style::color(style::ColorRole::Text))
        .disabled_style(|s| s.text_color(style::color(style::ColorRole::Quiet)))
        .selected_style(|s| s.bg(style::color(style::ColorRole::Selection)))
}
