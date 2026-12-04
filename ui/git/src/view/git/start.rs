//! Onboarding body for a workspace root that is not yet a usable repository.
//! Actions here are the only place the Git pane writes; every one is a single
//! explicit intent owned by the reader.
use nsh_core::element::SubmitBehavior;
use octarium_api::git::{GitIdentity, GitInitRequest, GitMutation, GitWorktreeCheckout};
use octarium_i18n::message::UiValue;
use octarium_ui_theme::style::ColorRole;

use super::*;
use crate::reader::GitPresence;
use crate::setup::{SetupStep, commit_paths};
use crate::view::git::GitWorkspaceOpen;

/// Panel-local drafts. They live with the mounted pane, not in the reader: a
/// half-typed branch name is presentation state, not repository state.
#[derive(Clone)]
pub(super) struct Drafts {
    pub branch: Signal<String>,
    pub name: Signal<String>,
    pub email: Signal<String>,
    pub message: Signal<String>,
    pub worktree_path: Signal<String>,
    pub worktree_branch: Signal<String>,
    pub remote_name: Signal<String>,
    pub remote_url: Signal<String>,
}

impl Drafts {
    pub fn new() -> Self {
        Self {
            branch: signal(String::new()),
            name: signal(String::new()),
            email: signal(String::new()),
            message: signal(String::new()),
            worktree_path: signal(String::new()),
            worktree_branch: signal(String::new()),
            remote_name: signal(String::new()),
            remote_url: signal(String::new()),
        }
    }

    fn identity(&self) -> Option<GitIdentity> {
        let name = self.name.get().trim().to_owned();
        let email = self.email.get().trim().to_owned();
        (!name.is_empty() && !email.is_empty()).then_some(GitIdentity { name, email })
    }

    /// `init.defaultBranch` when the probe supplied one, otherwise the
    /// conventional default. Creating a repository must not be blocked on a
    /// probe that reports the same fallback.
    /// Sibling destination for a linked worktree. Derived from the repository
    /// root the pane already shows; never invented when the root is unknown.
    pub fn seed_worktree(&self, root: &std::path::Path) {
        if !self.worktree_path.get().is_empty() {
            return;
        }
        let name = root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("worktree");
        let branch = self.worktree_branch.get_untracked().trim().to_owned();
        let suffix = if branch.is_empty() {
            "wt".to_owned()
        } else {
            branch.clone()
        };
        if let Some(parent) = root.parent() {
            self.worktree_path.set(
                parent
                    .join(format!("{name}-{suffix}"))
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        if branch.is_empty() {
            self.worktree_branch.set(format!("{name}-wt"));
        }
    }

    fn remote_name_or_default(&self) -> String {
        let name = self.remote_name.get().trim().to_owned();
        if name.is_empty() {
            "origin".to_owned()
        } else {
            name
        }
    }

    fn branch_or_default(&self) -> String {
        let branch = self.branch.get().trim().to_owned();
        if branch.is_empty() {
            "main".to_owned()
        } else {
            branch
        }
    }

    fn message(&self) -> String {
        let message = self.message.get().trim().to_owned();
        if message.is_empty() {
            "Initial commit".to_owned()
        } else {
            message
        }
    }
}

pub(super) fn body(
    model: Prop<GitView>,
    requested: Signal<Option<SetupStep>>,
    copy: GitCopy,
    drafts: Drafts,
    submit: Submit,
    open: Option<GitWorkspaceOpen>,
) -> impl IntoElement {
    view()
        .flex_col()
        .w_full()
        .gap(px(space::SM))
        .px(px(dimension::FILE_TREE_INSET_X))
        .pt(px(space::SM))
        .pb(px(space::MD))
        .child(
            text(move || heading(&model, &requested, copy))
                .modern_type(style::typography::AGENT_DETAIL_HEADING)
                .text_color(style::color(ColorRole::Text))
                .w_full(),
        )
        .child(text(move || explanation(&model, &requested, copy)).modern_secondary())
        .child(card(model, requested, copy, drafts, submit.clone(), open))
        // A refused setup action stays beside the card that caused it, with the
        // original detail; it is never a window-level interruption.
        .child(when(
            move || {
                model.with(|m| {
                    m.setup
                        .refusal
                        .as_deref()
                        .is_some_and(|refusal| !refusal.is_empty())
                })
            },
            move || {
                text(move || model.with(|m| m.setup.refusal.clone().unwrap_or_default()))
                    .modern_secondary()
            },
        ))
        .child(details(model, copy, submit))
}

/// The step on screen: the one the repository's own facts derive, or the one the
/// toolbar asked for. A request never invents facts; it only opens a form.
fn active_step(model: &Prop<GitView>, requested: &Signal<Option<SetupStep>>) -> Option<SetupStep> {
    requested.get().or_else(|| model.with(|m| m.setup_step()))
}

fn heading(model: &Prop<GitView>, requested: &Signal<Option<SetupStep>>, copy: GitCopy) -> String {
    model.with(|m| {
        let view = m;
        match &view.presence {
            GitPresence::Absent => tr(copy, MessageId::GitSetupTitle),
            GitPresence::Unusable(_) => tr(copy, MessageId::GitSetupUnreadableTitle),
            GitPresence::ToolMissing => tr(copy, MessageId::GitSetupToolMissingTitle),
            GitPresence::ToolTooOld { .. } => tr(copy, MessageId::GitSetupToolOldTitle),
            GitPresence::Failed => tr(copy, MessageId::GitSetupUnreadableTitle),
            GitPresence::Repository | GitPresence::Unknown => match active_step(model, requested) {
                Some(SetupStep::Identity) => tr(copy, MessageId::GitSetupIdentityTitle),
                Some(SetupStep::FirstCommit) => tr(copy, MessageId::GitSetupFirstCommitTitle),
                Some(SetupStep::Worktree) => tr(copy, MessageId::GitSetupWorktreeTitle),
                Some(SetupStep::Remote) => tr(copy, MessageId::GitSetupRemoteTitle),
                _ => String::new(),
            },
        }
    })
}

fn explanation(
    model: &Prop<GitView>,
    requested: &Signal<Option<SetupStep>>,
    copy: GitCopy,
) -> String {
    model.with(|m| {
        let view = m;
        match (&view.presence, active_step(model, requested)) {
            // Setup steps state only what they need: a heading, the fields and
            // one action. Explanations belong to states the user cannot fix by
            // filling a form.
            (GitPresence::Absent, _) => String::new(),
            (GitPresence::ToolMissing, _) => arg(
                copy,
                MessageId::GitSetupToolMissingBody,
                &[("version", "2.45")],
            ),
            (
                GitPresence::ToolTooOld {
                    version,
                    requirement,
                },
                _,
            ) => arg(
                copy,
                MessageId::GitSetupToolOldBody,
                &[("version", version), ("requirement", requirement)],
            ),
            (GitPresence::Failed, _) => tr(copy, MessageId::GitSetupUnreadableBody),
            (_, Some(SetupStep::Identity))
            | (_, Some(SetupStep::Worktree))
            | (_, Some(SetupStep::Remote))
            | (_, Some(SetupStep::FirstCommit)) => String::new(),
            _ => String::new(),
        }
    })
}

fn card(
    model: Prop<GitView>,
    requested: Signal<Option<SetupStep>>,
    copy: GitCopy,
    drafts: Drafts,
    submit: Submit,
    open: Option<GitWorkspaceOpen>,
) -> impl IntoElement {
    let init_drafts = drafts.clone();
    let init_submit = submit.clone();
    let identity_drafts = drafts.clone();
    let identity_submit = submit.clone();
    let commit_drafts = drafts.clone();
    let commit_submit = submit.clone();
    let tool_submit = submit.clone();
    let panel_open = open.clone();
    let has_open = open.is_some();
    let opened_submit = submit.clone();
    let worktree_drafts = drafts.clone();
    let worktree_submit = submit.clone();
    let remote_drafts = drafts.clone();
    let remote_submit = submit.clone();
    let remote_later = submit.clone();
    view()
        .flex_col()
        .w_full()
        .gap(px(space::SM))
        // Init: the repository does not exist yet.
        .child(when(
            move || {
                model.with(|m| {
                    matches!(m.presence, GitPresence::Absent)
                        && m.setup_step() == Some(SetupStep::Init)
                })
            },
            move || {
                let drafts = init_drafts.clone();
                let submit = init_submit.clone();
                card_frame(copy)
                    .child(field(
                        copy,
                        MessageId::GitSetupInitBranch,
                        drafts.branch,
                        false,
                    ))
                    .child(field(
                        copy,
                        MessageId::GitSetupAuthorName,
                        drafts.name,
                        false,
                    ))
                    .child(field(
                        copy,
                        MessageId::GitSetupAuthorEmail,
                        drafts.email,
                        false,
                    ))
                    .child(text(move || tr(copy, MessageId::GitSetupLocalOnly)).modern_secondary())
                    .child(
                        octarium_ui_component::button::button(
                            octarium_ui_component::button::ButtonTone::Primary,
                            octarium_ui_component::button::ButtonSize::Default,
                        )
                        .accessibility_label(move || {
                            Some(tr(copy, MessageId::GitSetupCreate).into())
                        })
                        .disabled(move || model.with(|m| m.loading))
                        .on_press(move || {
                            let branch = drafts.branch_or_default();
                            if branch.is_empty() {
                                return;
                            }
                            admit(&model, &submit, || {
                                GitAction::Init(GitInitRequest {
                                    initial_branch: branch.clone(),
                                    identity: drafts.identity(),
                                })
                            });
                        })
                        .child(text(move || tr(copy, MessageId::GitSetupCreate))),
                    )
                    .into_element()
            },
        ))
        // Identity: a repository created here still needs an author.
        .child(when(
            move || active_step(&model, &requested) == Some(SetupStep::Identity),
            move || {
                let drafts = identity_drafts.clone();
                let submit = identity_submit.clone();
                card_frame(copy)
                    .child(field(
                        copy,
                        MessageId::GitSetupAuthorName,
                        drafts.name,
                        false,
                    ))
                    .child(field(
                        copy,
                        MessageId::GitSetupAuthorEmail,
                        drafts.email,
                        false,
                    ))
                    .child(text(move || tr(copy, MessageId::GitSetupLocalOnly)).modern_secondary())
                    .child(
                        octarium_ui_component::button::button(
                            octarium_ui_component::button::ButtonTone::Primary,
                            octarium_ui_component::button::ButtonSize::Default,
                        )
                        .accessibility_label(move || {
                            Some(tr(copy, MessageId::GitSetupSaveIdentity).into())
                        })
                        .disabled(move || model.with(|m| m.loading))
                        .on_press(move || {
                            let Some(identity) = drafts.identity() else {
                                return;
                            };
                            admit(&model, &submit, || {
                                GitAction::Mutate(GitMutation::SetIdentity {
                                    identity: identity.clone(),
                                })
                            });
                        })
                        .child(text(move || tr(copy, MessageId::GitSetupSaveIdentity))),
                    )
                    .into_element()
            },
        ))
        // First commit: stage exactly the changed paths the panel just showed.
        .child(when(
            move || active_step(&model, &requested) == Some(SetupStep::FirstCommit),
            move || {
                let drafts = commit_drafts.clone();
                let submit = commit_submit.clone();
                card_frame(copy)
                    .child(field(
                        copy,
                        MessageId::GitSetupMessage,
                        drafts.message,
                        false,
                    ))
                    .child(
                        text(move || {
                            let paths = model.with(|m| {
                                m.status().map_or(0, |status| commit_paths(status).len())
                            });
                            if paths == 0 {
                                tr(copy, MessageId::GitSetupNoFiles)
                            } else {
                                String::new()
                            }
                        })
                        .modern_secondary(),
                    )
                    .child(
                        octarium_ui_component::button::button(
                            octarium_ui_component::button::ButtonTone::Primary,
                            octarium_ui_component::button::ButtonSize::Default,
                        )
                        .accessibility_label(move || {
                            Some(tr(copy, MessageId::GitSetupCommitNow).into())
                        })
                        .disabled(move || {
                            model.with(|m| {
                                m.loading
                                    || m.status()
                                        .is_none_or(|status| commit_paths(status).is_empty())
                            })
                        })
                        .on_press(move || {
                            let paths = model.with_untracked(|m| {
                                m.status().map(commit_paths).unwrap_or_default()
                            });
                            if paths.is_empty() {
                                return;
                            }
                            let message = drafts.message();
                            admit(&model, &submit, || GitAction::FirstCommit {
                                paths: paths.clone(),
                                message: message.clone(),
                            });
                        })
                        .child(text(move || tr(copy, MessageId::GitSetupCommitNow))),
                    )
                    .into_element()
            },
        ))
        // Linked worktree: the last optional step of the onboarding flow.
        .child(when(
            move || active_step(&model, &requested) == Some(SetupStep::Worktree),
            move || {
                let drafts = worktree_drafts.clone();
                let submit = worktree_submit.clone();
                let later = worktree_submit.clone();
                card_frame(copy)
                    .child(field(
                        copy,
                        MessageId::GitSetupWorktreePath,
                        drafts.worktree_path,
                        false,
                    ))
                    .child(field(
                        copy,
                        MessageId::GitSetupWorktreeBranch,
                        drafts.worktree_branch,
                        true,
                    ))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::SM))
                            .child(
                                octarium_ui_component::button::button(
                                    octarium_ui_component::button::ButtonTone::Primary,
                                    octarium_ui_component::button::ButtonSize::Default,
                                )
                                .accessibility_label(move || {
                                    Some(tr(copy, MessageId::GitSetupWorktreeCreate).into())
                                })
                                .disabled({
                                    let drafts = drafts.clone();
                                    move || {
                                        model.with(|m| m.loading)
                                            || drafts.worktree_path.get().trim().is_empty()
                                            || drafts.worktree_branch.get().trim().is_empty()
                                    }
                                })
                                .on_press(move || {
                                    let path =
                                        drafts.worktree_path.get_untracked().trim().to_owned();
                                    let branch =
                                        drafts.worktree_branch.get_untracked().trim().to_owned();
                                    if path.is_empty() || branch.is_empty() {
                                        return;
                                    }
                                    admit(&model, &submit, || {
                                        GitAction::Mutate(GitMutation::AddWorktree {
                                            path: std::path::PathBuf::from(path.clone()),
                                            checkout: GitWorktreeCheckout::NewBranch {
                                                name: branch.clone(),
                                                start_point: None,
                                            },
                                        })
                                    });
                                })
                                .child(text(move || tr(copy, MessageId::GitSetupWorktreeCreate))),
                            )
                            .child(
                                octarium_ui_component::button::button(
                                    octarium_ui_component::button::ButtonTone::Ghost,
                                    octarium_ui_component::button::ButtonSize::Default,
                                )
                                .accessibility_label(move || {
                                    Some(tr(copy, MessageId::GitSetupWorktreeLater).into())
                                })
                                .on_press(move || {
                                    // A form the toolbar opened closes by itself;
                                    // only the onboarding prompt records a dismissal.
                                    if requested.get_untracked().is_some() {
                                        requested.set(None);
                                    } else {
                                        admit(&model, &later, || {
                                            GitAction::DismissSetup(SetupStep::Worktree)
                                        });
                                    }
                                })
                                .child(text(move || tr(copy, MessageId::GitSetupWorktreeLater))),
                            ),
                    )
                    .into_element()
            },
        ))
        // The created worktree is offered as a workspace, not as a path to copy.
        .child(when(
            move || {
                model.with(|m| {
                    m.setup.initialized
                        && m.snapshot
                            .as_ref()
                            .is_some_and(|s| s.value.worktrees.iter().any(|t| !t.main))
                })
            },
            move || {
                let open = panel_open.clone();
                let submit = opened_submit.clone();
                card_frame(copy)
                    .child(text(move || created_worktree(&model)).modern_secondary())
                    // No host callback means no button: the pane never offers an
                    // action it cannot complete.
                    .child(when(
                        move || has_open,
                        move || {
                            let open = open.clone();
                            let submit = submit.clone();
                            octarium_ui_component::button::button(
                                octarium_ui_component::button::ButtonTone::Primary,
                                octarium_ui_component::button::ButtonSize::Default,
                            )
                            .accessibility_label(move || {
                                Some(tr(copy, MessageId::GitSetupWorktreeOpen).into())
                            })
                            .on_press(move || {
                                let Some(path) = worktree_path(&model) else {
                                    return;
                                };
                                if let Some(open) = &open
                                    && let Err(error) = (open.0)(path)
                                {
                                    let _ = submit(GitIntent {
                                        scope: model
                                            .with_untracked(|m| m.scope.clone())
                                            .expect("pane scope"),
                                        generation: model.with_untracked(|m| m.generation),
                                        action: GitAction::ReportSetupRefusal(error),
                                    });
                                }
                            })
                            .child(text(move || tr(copy, MessageId::GitSetupWorktreeOpen)))
                        },
                    ))
                    .into_element()
            },
        ))
        // Remote: named destination only. No fetch, no reachability claim.
        .child(when(
            move || active_step(&model, &requested) == Some(SetupStep::Remote),
            move || {
                let drafts = remote_drafts.clone();
                let submit = remote_submit.clone();
                let later = remote_later.clone();
                card_frame(copy)
                    .child(field(
                        copy,
                        MessageId::GitSetupRemoteName,
                        drafts.remote_name,
                        false,
                    ))
                    .child(field(
                        copy,
                        MessageId::GitSetupRemoteUrl,
                        drafts.remote_url,
                        true,
                    ))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::SM))
                            .child(
                                octarium_ui_component::button::button(
                                    octarium_ui_component::button::ButtonTone::Primary,
                                    octarium_ui_component::button::ButtonSize::Default,
                                )
                                .accessibility_label(move || {
                                    Some(tr(copy, MessageId::GitSetupRemoteAdd).into())
                                })
                                .disabled({
                                    let drafts = drafts.clone();
                                    move || {
                                        model.with(|m| m.loading)
                                            || drafts.remote_url.get().trim().is_empty()
                                    }
                                })
                                .on_press(move || {
                                    let name = drafts.remote_name_or_default();
                                    let url = drafts.remote_url.get_untracked().trim().to_owned();
                                    if url.is_empty() {
                                        return;
                                    }
                                    admit(&model, &submit, || {
                                        GitAction::Mutate(GitMutation::AddRemote {
                                            name: name.clone(),
                                            url: url.clone(),
                                        })
                                    });
                                })
                                .child(text(move || tr(copy, MessageId::GitSetupRemoteAdd))),
                            )
                            .child(
                                octarium_ui_component::button::button(
                                    octarium_ui_component::button::ButtonTone::Ghost,
                                    octarium_ui_component::button::ButtonSize::Default,
                                )
                                .accessibility_label(move || {
                                    Some(tr(copy, MessageId::GitSetupLater).into())
                                })
                                .on_press(move || {
                                    if requested.get_untracked().is_some() {
                                        requested.set(None);
                                    } else {
                                        admit(&model, &later, || {
                                            GitAction::DismissSetup(SetupStep::Remote)
                                        });
                                    }
                                })
                                .child(text(move || tr(copy, MessageId::GitSetupLater))),
                            ),
                    )
                    .into_element()
            },
        ))
        // Tool and unusable states explain only; a retry belongs to the panel
        // toolbar so both read and presence share one action.
        .child(when(
            move || {
                model.with(|m| {
                    matches!(
                        m.presence,
                        GitPresence::ToolMissing | GitPresence::ToolTooOld { .. }
                    )
                })
            },
            move || {
                let submit = tool_submit.clone();
                card_frame(copy).child(
                    octarium_ui_component::button::button(
                        octarium_ui_component::button::ButtonTone::Ghost,
                        octarium_ui_component::button::ButtonSize::Default,
                    )
                    .accessibility_label(move || Some(tr(copy, MessageId::GitSetupRetry).into()))
                    .on_press(move || admit(&model, &submit, || GitAction::Probe))
                    .child(text(move || tr(copy, MessageId::GitSetupRetry))),
                )
            },
        ))
}

/// A step is a stack of fields and one action, not a card. The pane's own
/// inset already separates it from the shell, and inputs carry the only fill;
/// a second surface here would compete with them and flatten the field edge.
fn card_frame(copy: GitCopy) -> View {
    let _ = copy;
    view().flex_col().w_full().gap(px(space::SM))
}

/// The linked worktree this pane created, from the last observation.
fn worktree_path(model: &Prop<GitView>) -> Option<std::path::PathBuf> {
    model.with_untracked(|m| {
        m.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .value
                .worktrees
                .iter()
                .rev()
                .find(|tree| !tree.main)
                .map(|tree| tree.path.clone())
        })
    })
}

fn created_worktree(model: &Prop<GitView>) -> String {
    worktree_path(model).map_or_else(String::new, |path| path.to_string_lossy().into_owned())
}

fn field(copy: GitCopy, label: MessageId, value: Signal<String>, focus: bool) -> View {
    use octarium_ui_component::input::{labeled_field, text_field, yield_keyboard_on_focus};

    labeled_field(
        move || tr(copy, label),
        yield_keyboard_on_focus(
            text_field()
                .label(move || tr(copy, label))
                .value(move || value.get())
                .auto_focus(focus)
                .submit_behavior(SubmitBehavior::Submit)
                .on_change(move |text: &str| value.set(text.to_owned())),
        ),
    )
}

/// Raw backend detail stays collapsed: it is evidence, not the message.
fn details(model: Prop<GitView>, copy: GitCopy, submit: Submit) -> impl IntoElement {
    view()
        .flex_col()
        .w_full()
        .gap(px(space::XS))
        .child(when(
            move || model.with(|m| m.diagnostic.is_some() || m.setup.refusal.is_some()),
            move || {
                text(move || {
                    let detail =
                        model.with(|m| m.setup.refusal.clone().or_else(|| m.diagnostic.clone()));
                    detail.map_or_else(
                        || tr(copy, MessageId::GitSetupDetails),
                        |detail| format!("{}: {detail}", tr(copy, MessageId::GitSetupDetails)),
                    )
                })
                .modern_secondary()
            },
        ))
        .child(when(
            move || model.with(|m| matches!(m.presence, GitPresence::Failed)),
            move || {
                let submit = submit.clone();
                octarium_ui_component::button::button(
                    octarium_ui_component::button::ButtonTone::Ghost,
                    octarium_ui_component::button::ButtonSize::Default,
                )
                .accessibility_label(move || Some(tr(copy, MessageId::GitSetupRetry).into()))
                .on_press(move || admit(&model, &submit, || GitAction::Probe))
                .child(text(move || tr(copy, MessageId::GitSetupRetry)))
            },
        ))
}

/// Submit one intent for the pane's current scope and generation.
pub(super) fn admit(model: &Prop<GitView>, submit: &Submit, action: impl FnOnce() -> GitAction) {
    let view = model.with_untracked(|m| m.clone());
    if let Some(scope) = view.scope {
        let _ = submit(GitIntent {
            scope,
            generation: view.generation,
            action: action(),
        });
    }
}

fn arg(copy: GitCopy, id: MessageId, args: &[(&'static str, &str)]) -> String {
    let args = args
        .iter()
        .map(|(key, value)| (*key, UiValue::Text((*value).to_owned())))
        .collect::<Vec<_>>();
    copy.with(|i18n| i18n.borrow_mut().tr(id, &args))
}
