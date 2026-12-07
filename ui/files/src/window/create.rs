//! Shell arbitration, focus, and runtime adapter for mounted file creation.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::{BackendError, ServiceId};
use octarium_i18n::message::UiText;

use super::{FilesWindowHost, FilesWindowState};
#[cfg(feature = "test-support")]
use crate::TreeProjectionKey;
#[cfg(feature = "test-support")]
use crate::view::files::FileCreateKind;
use crate::{
    create::window::{Start, Tick},
    runtime::FileCreateCapture,
    view::files::{Create, CreateTarget},
};

impl FilesWindowState {
    pub fn create_name_visible(&self) -> bool {
        self.creation
            .active()
            .with(|form| form.as_ref().is_some_and(|form| form.visible.get()))
    }

    fn create_target_current<H: FilesWindowHost>(
        &self,
        host: &H,
        service: &ServiceId,
        target: &CreateTarget,
    ) -> bool {
        host.with_create_observation(|observation| {
            (self.creation.accepts)(observation, service, target)
        })
    }

    #[cfg(feature = "test-support")]
    pub fn prepare_file_name<H: FilesWindowHost>(
        &self,
        host: &H,
        capture: FileCreateCapture,
        key: TreeProjectionKey,
        trigger: ElementRef,
    ) -> Result<(), BackendError> {
        let target = CreateTarget {
            scope: capture.scope.clone(),
            key,
            path: crate::FilesTreePath::Root,
            kind: crate::TreeProjectionKind::Directory,
            create_kind: FileCreateKind::File,
        };
        self.prepare_file_target(host, capture, target, trigger)
    }

    pub fn create_callback<H: FilesWindowHost + Clone + 'static>(&self, host: &H) -> Create {
        let state = self.clone();
        let host = host.clone();
        Rc::new(move |target, trigger| {
            let service = host
                .model_service()
                .ok_or_else(|| UiText::verbatim("The workspace service is unavailable"))?;
            let capture = FileCreateCapture {
                scope: target.scope.clone(),
                service,
            };
            state
                .prepare_file_target(&host, capture, target, trigger)
                .map_err(|error| UiText::verbatim(error.to_string()))
        })
    }

    fn prepare_file_target<H: FilesWindowHost>(
        &self,
        host: &H,
        capture: FileCreateCapture,
        target: CreateTarget,
        trigger: ElementRef,
    ) -> Result<(), BackendError> {
        let blocked = host.create_blocked();
        let connection_available = host.connection_available();
        let admitted = host.with_create_observation(|observation| {
            (self.creation.admit)(Start {
                scope: capture.scope.clone(),
                service: capture.service.clone(),
                target,
                blocked,
                observation,
                connection_available,
            })
        })?;
        (self.creation.start)(
            admitted,
            Rc::new(move || {
                trigger.focus();
            }),
            &mut |parent| {
                let ticket = host.prepare_file_directory(capture.clone(), parent)?;
                self.dismiss_mutation();
                Ok(ticket)
            },
        )
    }

    pub fn create_name_is_current(&self, token: &Rc<()>) -> bool {
        (self.creation.is_current)(token)
    }

    pub fn submit_create_name<H: FilesWindowHost>(&self, host: &H) {
        (self.creation.submit)(host.navigation_blocked(), &|service, target| {
            self.create_target_current(host, service, target)
        });
    }

    pub fn dismiss_create_name<H: FilesWindowHost>(&self, host: &H) {
        (self.creation.dismiss)(&|service, target| {
            self.create_target_current(host, service, target) && host.can_restore_focus()
        });
    }

    pub fn poll_create_name<H: FilesWindowHost>(&self, host: &H) {
        (self.creation.tick)(Tick {
            blocked: &|| host.navigation_blocked(),
            current: &|service, target| self.create_target_current(host, service, target),
            can_restore_focus: &|| host.can_restore_focus(),
            scope_current: &|scope| host.scope_is_current(scope),
            refresh: &|intent| host.refresh_files(intent),
        });
    }

    /// Mount inline create forms inside the tree row or root header.
    pub fn inline_create<H: FilesWindowHost + Clone + 'static>(
        &self,
        host: &H,
        copy: crate::view::files::FileCopy,
    ) -> crate::view::files::InlineCreate {
        let state = self.clone();
        let host = host.clone();
        crate::view::files::InlineCreate(Rc::new(move |anchor| {
            let files = state.creation.active();
            let create_state = state.clone();
            let create_host = host.clone();
            let check_host = host.clone();
            let depth = anchor.as_ref().map_or(0, |(_, _, depth)| *depth);
            each(
                move || {
                    files.with(|f| {
                        f.as_ref()
                            .filter(|f| {
                                if !f.visible.get() {
                                    return false;
                                }
                                let (scope, key) = f.anchor();
                                if let Some((row_scope, row_key, _)) = &anchor {
                                    return scope == row_scope && key == row_key;
                                }
                                // Root and forms with no visible parent have a
                                // home above the tree rather than disappearing.
                                check_host.with_create_observation(|observation| {
                                    fn contains(
                                        item: &crate::TreeProjectionItem,
                                        key: &crate::TreeProjectionKey,
                                    ) -> bool {
                                        &item.key == key
                                            || (item.expanded
                                                && item.children.iter().any(|c| contains(c, key)))
                                    }
                                    *key == crate::TreeProjectionKey::Node(
                                        crate::FilesTreePath::Root,
                                    ) || observation.files.scope.as_ref() != Some(scope)
                                        || observation.files.tree.as_ref().is_none_or(|root| {
                                            !root.children.iter().any(|item| contains(item, key))
                                        })
                                })
                            })
                            .map(|f| f.token.clone())
                            .into_iter()
                            .collect::<Vec<_>>()
                    })
                },
                Rc::as_ptr,
                move |_, _| {
                    let Some(file) = files.get_untracked() else {
                        return view().into_element();
                    };
                    create_form_view(&create_state, &create_host, file, depth, copy).into_element()
                },
            )
            .into_element()
        }))
    }
}

fn create_form_view<H: FilesWindowHost + Clone + 'static>(
    files_window: &FilesWindowState,
    host: &H,
    file: crate::create::Naming,
    depth: usize,
    copy: crate::view::files::FileCopy,
) -> impl IntoElement {
    use crate::view::files::form::{CreateForm, FormActions, NameFields, create_form};
    file.mount();
    let token = file.token.clone();
    let current_state = files_window.clone();
    let confirm_state = files_window.clone();
    let confirm_host = host.clone();
    let dismiss_state = files_window.clone();
    let dismiss_host = host.clone();
    create_form(
        CreateForm {
            name: NameFields {
                value: file.value,
                composing: file.composing,
            },
            kind: file.kind(),
            editable: file.editable(),
            status: Rc::new(move || file.status(copy)),
            actions: FormActions {
                current: Rc::new(move || current_state.create_name_is_current(&token)),
                confirm: Rc::new(move || confirm_state.submit_create_name(&confirm_host)),
                dismiss: Rc::new(move || dismiss_state.dismiss_create_name(&dismiss_host)),
            },
        },
        depth,
        copy,
    )
}
