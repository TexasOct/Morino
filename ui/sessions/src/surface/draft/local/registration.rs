//! Scoped project registration from the draft picker. The command receipt
//! and the host's published directory can arrive in either order.
use super::*;
use crate::composer::view::PickerAction;
use nsh_core::keymap::When;
#[cfg(test)]
use octarium_api::ServiceId;
use octarium_domain::workspace::ProjectId;
use octarium_ui_kit::style::{self, ModernStyled, space, typography};
use octarium_ui_surface::frame::dialog;
use std::{path::PathBuf, time::Duration};

pub use octarium_ui_core::runtime::draft::RegistrationHost;
type Poll = Box<dyn FnMut() -> Result<Option<ProjectId>, String>>;
type Register = dyn Fn(RegistrationHost, PathBuf) -> Result<Poll, String>;
pub struct DraftRegistration(pub Rc<Register>);

pub(in crate::surface::draft) struct Registration {
    pub add: PickerAction,
    pub active: Memo<bool>,
    pub form: AnyElement,
}

impl LocalDraft {
    pub(super) fn choose_project(
        &self,
        settings: catalog::Controls,
        selection: WorkspaceDraftProjectSelection,
    ) {
        if self.sending.get_untracked()
            || self.selection.get_untracked().as_ref() == Some(&selection)
        {
            return;
        }
        batch(|| {
            settings.reset();
            self.selection.set(Some(selection.clone()));
            self.update(|d| {
                d.target = None;
                d.project_selection = Some(selection);
            });
        });
    }

    pub(in crate::surface::draft) fn registration(
        self: &Rc<Self>,
        host: &HostBridge,
        settings: catalog::Controls,
    ) -> Registration {
        let copy = host.snapshot.locale;
        let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
        let service = host.service::<DraftRegistration>();
        let local = self.clone();
        let hosts = self.hosts;
        let current = computed(move || {
            let backend = local.backend()?;
            hosts.with(|rows| {
                rows.iter()
                    .find(|h| h.registry.backend == backend)?
                    .registration
                    .clone()
            })
        });
        let visit = signal(0u64);
        let editing = signal(false);
        let pending = signal(false);
        let path = signal(String::new());
        let composing = signal(false);
        let choice = self.selection;
        let sending = self.sending;
        let feedback = self.feedback;
        effect(move || {
            current.get();
            choice.get();
            visit.update(|v| *v = v.wrapping_add(1));
            editing.set(false);
            pending.set(false);
            composing.set(false);
            path.set(String::new());
        });
        let guards = host.guards().clone();
        effect(move || {
            if composing.get() && editing.get() {
                let lease = guards.acquire(GuardKind::ImeComposition);
                cleanup(move || drop(lease));
            }
        });
        let active = computed(move || pending.get() || editing.get());
        let enabled = service.is_some();
        let allowed = move || enabled && !sending.get() && !active.get() && current.get().is_some();
        let local = self.clone();
        // Both the menu and remote field disappear on submission. Poll the
        // receipt for the lifetime of this draft editor.
        let owner = Owner::current();
        let submit = Rc::new(move |remote: Option<PathBuf>| {
            let (Some(service), Some(source)) = (service.clone(), current.get_untracked()) else {
                return;
            };
            if sending.get_untracked()
                || pending.get_untracked()
                || source.local == remote.is_some()
            {
                return;
            }
            // A new host with an empty directory can publish several rows
            // before its registration receipt. Wait for the exact project.
            local.chosen_host.set(Some(source.registry.backend.clone()));
            let captured = visit.get_untracked();
            let local = local.clone();
            feedback.set(None);
            pending.set(true);
            editing.set(false);
            owner.run(|| {
                spawn(async move {
                    let valid = || {
                        visit.try_get() == Some(captured)
                            && current.try_get().flatten().as_ref() == Some(&source)
                    };
                    let result = async {
                        let path = match remote {
                            Some(path) => path,
                            None => {
                                let dialog = nsh_core::file_dialog::OpenDialog::folders()
                                    .button_label(tr(MessageId::NavigatorAddProject));
                                let Some(path) = nsh_core::element::pick_paths(dialog)
                                    .await
                                    .map_err(|e| e.to_string())?
                                    .and_then(|v| v.into_iter().next())
                                else {
                                    return Ok(None);
                                };
                                path
                            }
                        };
                        if !valid() {
                            return Ok(None);
                        }
                        let mut poll = (service.0)(source.clone(), path)?;
                        while valid() {
                            if let Some(project) = poll()? {
                                return Ok(Some(project));
                            }
                            nsh_core::element::timer(Duration::from_millis(30)).await;
                        }
                        Ok(None)
                    }
                    .await;
                    if valid() {
                        pending.set(false);
                        match result {
                            Ok(Some(project)) => local.choose_project(
                                settings,
                                WorkspaceDraftProjectSelection {
                                    backend: source.registry.backend,
                                    project,
                                },
                            ),
                            Err(e) => feedback.set(Some(e)),
                            Ok(None) => {}
                        }
                    }
                })
            });
        });
        let start = submit.clone();
        let add = PickerAction {
            label: MessageId::NavigatorAddProject,
            icon: "folder-plus",
            enabled: Rc::new(allowed),
            select: Rc::new(move || {
                if !allowed() {
                    return;
                }
                if current.get_untracked().is_some_and(|h| h.local) {
                    start(None);
                } else {
                    path.set(String::new());
                    composing.set(false);
                    editing.set(true);
                }
            }),
        };
        let unavailable = move || !path.with(|v| std::path::Path::new(v.trim()).is_absolute());
        let blocked = move || composing.get() || unavailable();
        let send = Rc::new(move || {
            if editing.get_untracked() && !blocked() {
                submit(Some(PathBuf::from(path.get_untracked().trim())));
            }
        });
        let form = view()
            .flex_col()
            .style_when(move || !active.get(), |s| s.hidden())
            .child(when(
                move || pending.get(),
                move || text(move || tr(MessageId::WorkspaceDraftProjectAdding)).modern_secondary(),
            ))
            .child(when(
                move || editing.get(),
                move || {
                    let enter = send.clone();
                    let click = send.clone();
                    let field = element_ref();
                    let focused = stored(std::cell::Cell::new(false));
                    on_key_with(
                        "escape",
                        KeyOptions {
                            when: When::Always,
                            repeat: false,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            if !composing.get_untracked() {
                                editing.set(false);
                            }
                        },
                    );
                    view()
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.with(|v| v.replace(true)) {
                                field.focus();
                            }
                        })
                        .modern_card()
                        .flex_col()
                        .gap(px(space::SM))
                        .p(px(space::MD))
                        .child(
                            text(move || tr(MessageId::WorkspaceDraftProjectPath))
                                .modern_type(typography::BODY)
                                .text_color(style::color(style::ColorRole::Text)),
                        )
                        .child(
                            text(move || tr(MessageId::WorkspaceDraftProjectPathHint))
                                .modern_secondary(),
                        )
                        .child(
                            dialog::field()
                                .element_ref(&field)
                                .label(move || tr(MessageId::WorkspaceDraftProjectPath))
                                .placeholder(move || tr(MessageId::WorkspaceDraftProjectPath))
                                .value(move || path.get())
                                .on_change(move |v: &str| path.set(v.to_owned()))
                                .on_composition_change(move |e: &Composition| {
                                    composing.set(e.composing)
                                })
                                .on_submit(move |_: &str| enter()),
                        )
                        .child(
                            dialog::actions()
                                .child(
                                    dialog::text_action(|| dialog::Action::Neutral)
                                        .on_press(move || editing.set(false))
                                        .child(text(move || tr(MessageId::NavigatorCancel))),
                                )
                                .child(
                                    dialog::text_action(|| dialog::Action::Primary)
                                        .disabled_style(move |s| {
                                            s.opacity(move || {
                                                style::availability_opacity(unavailable(), 1.0)
                                            })
                                        })
                                        .disabled(blocked)
                                        .on_press(move || click())
                                        .child(text(move || tr(MessageId::NavigatorAddProject))),
                                ),
                        )
                },
            ))
            .into_element();
        Registration { add, active, form }
    }
}

#[cfg(all(test, unix))]
mod tests;
