//! Window placement, image-source binding, and focus coordination for Files navigation.

use std::rc::Rc;

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_text::markdown::{FileTarget, ImageLoadSink, ImageSourceHost};
use octarium_ui_theme::design::FeedbackLevel;

use super::{FilesWindowApi, FilesWindowState, LinkFeedback, Navigation};
use crate::{
    browser::FilesScope,
    editor::{
        FileNavigation, Intent, NavigationOrigin, OpenedFile, OriginObservation, WindowActivation,
        WindowNavigationEffect, WindowTick,
    },
    view::{
        editor::{DocumentKey, DocumentLineJump},
        files::{Open, register_image_loader},
    },
};

fn workspace_image_scope(workspace: &WorkspaceKey) -> nsh_core::element::SharedString {
    format!(
        "{}:{}",
        workspace.backend.as_str(),
        workspace.workspace.as_str()
    )
    .into()
}

fn image_load_sink(
    api: &FilesWindowApi,
    resolve_workspace: impl Fn() -> Option<WorkspaceKey> + 'static,
) -> ImageLoadSink {
    let connected = api.connection_available();
    let root_host = api.clone();
    let request_host = api.clone();
    register_image_loader(
        connected,
        move || {
            let workspace = resolve_workspace()?;
            let root = root_host.workspace_root(&workspace);
            Some((workspace, root))
        },
        move |workspace| request_host.image_requests(workspace),
    )
}

pub fn image_source_host(api: &FilesWindowApi, workspace: &WorkspaceKey) -> ImageSourceHost {
    let target = workspace.clone();
    ImageSourceHost::new(
        workspace_image_scope(workspace),
        image_load_sink(api, move || Some(target.clone())),
    )
}

pub fn image_source_host_dynamic(
    api: &FilesWindowApi,
    resolve_workspace: impl Fn() -> Option<WorkspaceKey> + 'static,
) -> ImageSourceHost {
    let resolve = Rc::new(resolve_workspace);
    let scope_resolve = resolve.clone();
    ImageSourceHost::with_dynamic_scope(
        "",
        Rc::new(move || {
            scope_resolve()
                .as_ref()
                .map(workspace_image_scope)
                .unwrap_or_default()
        }),
        image_load_sink(api, move || resolve()),
    )
}

impl FilesWindowState {
    pub fn cancel_preparation(&self, api: &FilesWindowApi) {
        api.cancel_other_focus();
        self.line_jump.set(None);
        if !self.activating.get_untracked() {
            self.navigation.borrow_mut().take();
        }
    }

    pub fn open_callback(&self, api: &FilesWindowApi) -> Open {
        let state = self.clone();
        let api = api.clone();
        Rc::new(move |scope, file| {
            let active = api.active_content();
            state.open_file_intent(&active, scope, file)
        })
    }

    /// Submit from the owning leaf, never whichever window or pane last had focus.
    /// Resolve relative links on the daemon's project root, not the client CWD.
    pub fn open_file_link(
        &self,
        api: &FilesWindowApi,
        workspace: &WorkspaceKey,
        target: &FileTarget,
        feedback: Option<LinkFeedback>,
    ) -> bool {
        let result = (|| {
            let unavailable = || UiText::message(MessageId::ShellFilesUnavailable);
            if api.navigation_blocked() {
                return Err(UiText::message(MessageId::ShellFinishComposing));
            }
            if api.selected_workspace().as_ref() != Some(workspace) || !api.is_observing() {
                return Err(unavailable());
            }
            let path = if target.path.is_absolute() {
                target.path.clone()
            } else {
                let root = api.workspace_root(workspace).ok_or_else(unavailable)?;
                root.join(&target.path)
            };
            let file = WorkspaceFileId::from_absolute_path(path).map_err(|_| unavailable())?;
            let scope = api
                .file_editor(workspace)
                .and_then(|editor| editor.view().scope)
                .ok_or_else(unavailable)?;
            api.activate_leaf();
            self.open_file_intent(api, scope, file)?;
            if let Some(nav) = self.navigation.borrow_mut().as_mut() {
                nav.link_feedback = feedback.clone();
                nav.line = target.line;
            }
            Ok::<_, UiText>(())
        })();
        if let Err(message) = result
            && let Some(feedback) = feedback
        {
            (feedback)(message, FeedbackLevel::Error);
        }
        // This was a valid file action. Errors never fall through to the clipboard.
        true
    }

    fn fresh_file_origin(
        &self,
        api: &FilesWindowApi,
        origin: &NavigationOrigin,
        navigation: &FileNavigation,
    ) -> bool {
        let leaf_present = api.topology_contains(origin.leaf);
        let active_leaf = api.active_leaf();
        let selected_workspace = api.selected_workspace();
        let service = api.model_service();
        (self.navigation_registration.origin_is_current)(
            navigation,
            origin,
            OriginObservation {
                navigation_blocked: api.navigation_blocked(),
                request: api.current_request(),
                workspace: selected_workspace.as_ref(),
                service: service.as_ref(),
                leaf_present,
                active_leaf,
                leaf_selection: &|| {
                    (
                        api.leaf_close_locked(origin.leaf),
                        api.leaf_selection_revision(origin.leaf),
                    )
                },
            },
        )
    }

    fn admit_file_origin(
        &self,
        api: &FilesWindowApi,
        scope: &FilesScope,
        file: &WorkspaceFileId,
    ) -> Result<(), UiText> {
        if api.navigation_blocked() {
            return Err(UiText::message(MessageId::ShellFinishComposing));
        }
        if api.selected_workspace().as_ref() != Some(&scope.workspace)
            || api.current_request() != scope.request
        {
            return Err(UiText::message(MessageId::ShellFilesUnavailable));
        }
        // Check same-workspace editor source owners before asking the actor to prepare.
        if !api.can_place_file(api.leaf_id(), file) {
            return Err(UiText::message(MessageId::ShellFilesUnavailable));
        }
        Ok(())
    }

    fn open_file_intent(
        &self,
        api: &FilesWindowApi,
        scope: FilesScope,
        file: WorkspaceFileId,
    ) -> Result<(), UiText> {
        self.admit_file_origin(api, &scope, &file)?;
        let editor = api
            .file_editor(&scope.workspace)
            .ok_or_else(|| UiText::message(MessageId::ShellEditorUnavailable))?;
        let navigation = (self.navigation_registration.open)(editor, scope);
        self.prepare_file_navigation(api, navigation, file, false)
    }

    fn capture_file_origin(
        &self,
        api: &FilesWindowApi,
        navigation: FileNavigation,
        restoring: bool,
    ) -> Navigation {
        Navigation {
            origin: NavigationOrigin::capture(
                api.leaf_id(),
                if restoring {
                    Intent::Restore
                } else {
                    Intent::Select
                },
                api.selected_workspace(),
                api.current_request(),
                api.model_service(),
                api.selection_revision(),
            ),
            navigation,
            link_feedback: None,
            line: None,
            target: api.leaf_id(),
        }
    }

    fn prepare_file_navigation(
        &self,
        api: &FilesWindowApi,
        mut navigation: FileNavigation,
        file: WorkspaceFileId,
        restoring: bool,
    ) -> Result<(), UiText> {
        (self.navigation_registration.prepare)(&mut navigation, file)?;
        self.line_jump.set(None);
        *self.navigation.borrow_mut() = Some(self.capture_file_origin(api, navigation, restoring));
        Ok(())
    }

    pub fn select_file(&self, api: &FilesWindowApi, file: WorkspaceFileId) {
        if !api.can_place_file(api.leaf_id(), &file) {
            return;
        }
        let Some(workspace) = api.selected_workspace() else {
            return;
        };
        let Some(editor) = api.file_editor(&workspace) else {
            return;
        };
        let Some((navigation, opened)) = (self.navigation_registration.observed)(editor, &file)
        else {
            return;
        };
        api.activate_leaf();
        let Some(opened) = opened else {
            // A logical tab uses the same placement and activation as opening from Files.
            let _ = self.open_file_intent(api, navigation.scope().clone(), file);
            return;
        };
        let mut nav = self.capture_file_origin(api, navigation, false);
        api.activate_leaf();
        if self.begin_file_activation(api, &mut nav, opened, false) {
            *self.navigation.borrow_mut() = Some(nav);
        }
    }

    pub fn restore_selected_file(
        &self,
        api: &FilesWindowApi,
        navigation: FileNavigation,
        file: WorkspaceFileId,
    ) {
        if self
            .admit_file_origin(api, navigation.scope(), &file)
            .is_ok()
        {
            let _ = self.prepare_file_navigation(api, navigation, file, true);
        }
    }

    fn begin_file_activation(
        &self,
        api: &FilesWindowApi,
        nav: &mut Navigation,
        opened: OpenedFile,
        focus_owner: bool,
    ) -> bool {
        if !self.fresh_file_origin(api, &nav.origin, &nav.navigation) {
            return false;
        }
        let result = (self.navigation_registration.activate)(
            &mut nav.navigation,
            opened,
            WindowActivation {
                origin: &nav.origin,
                focus_owner,
                existing_owner: &|scope, file| api.existing_file_owner(&scope.workspace, file),
                can_place: &|target, file| api.can_place_file(target, file),
            },
        );
        match result {
            Ok(Some(target)) => {
                self.activating.set(true);
                nav.target = target;
                true
            }
            Ok(None) => false,
            Err(error) => {
                api.report_file_error(error);
                false
            }
        }
    }

    pub fn poll_navigation(&self, api: &FilesWindowApi) {
        let Some(mut nav) = self.navigation.borrow_mut().take() else {
            return;
        };
        let effect = (self.navigation_registration.poll)(
            &mut nav.navigation,
            WindowTick {
                origin_is_current: &|navigation| {
                    self.fresh_file_origin(api, &nav.origin, navigation)
                },
                release_activation: &|| self.activating.set(false),
            },
        );
        match effect {
            WindowNavigationEffect::Wait => {
                *self.navigation.borrow_mut() = Some(nav);
            }
            WindowNavigationEffect::Activate(opened) => {
                if self.begin_file_activation(api, &mut nav, opened, true) {
                    *self.navigation.borrow_mut() = Some(nav);
                }
            }
            WindowNavigationEffect::Publish(opened) => {
                self.publish_file_activation(api, nav, opened);
            }
            WindowNavigationEffect::Report(error) => api.report_file_error(error),
            WindowNavigationEffect::Discard => {}
        }
    }

    fn publish_file_activation(&self, api: &FilesWindowApi, nav: Navigation, opened: OpenedFile) {
        if nav.origin.intent == Intent::Restore {
            nsh_core::prelude::batch(|| {
                let _ = api.publish_file_placement(nav.target, &opened.file, true);
            });
            return;
        }
        let mut published = false;
        nsh_core::prelude::batch(|| {
            if !api.publish_file_placement(nav.target, &opened.file, false) {
                return;
            }
            published = true;
            self.opened.update(|seq| *seq += 1);
            if let Some(line) = nav.line {
                self.line_jump.set(Some(DocumentLineJump {
                    key: DocumentKey {
                        workspace: nav.navigation.scope().workspace.clone(),
                        file: opened.file.clone(),
                        incarnation: opened.incarnation,
                    },
                    editor: nav.navigation.editor().clone(),
                    scope: nav.navigation.scope().clone(),
                    line,
                }));
            }
        });
        if !published {
            return;
        }
        if let Some(feedback) = nav.link_feedback
            && opened.file.as_path().is_absolute()
        {
            feedback(
                UiText::message(MessageId::FileOutsideWorkspace).with_arg(
                    "path",
                    UiValue::Text(opened.file.as_path().display().to_string()),
                ),
                FeedbackLevel::Info,
            );
        }
    }
}
