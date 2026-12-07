//! Window placement and focus for file navigation, creation and recovery.
pub(crate) mod create;
pub(crate) mod mutate;

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_files::{
    browser::FilesScope,
    editor::{
        Editor, FileNavigation, NavigationOrigin, OpenedFile, OriginObservation, WindowActivation,
        WindowNavigationEffect, WindowTick,
    },
    view::{
        editor::{DocumentKey, DocumentLineJump},
        files::Open,
    },
};
use octarium_ui_surface::dock::tiling::LeafId;
use octarium_ui_text::markdown::{FileTarget, ImageLoadSink, ImageSourceHost};
use octarium_ui_theme::design::FeedbackLevel;

use crate::nsh::window::{ViewState, pane::item::PaneItem};

pub(super) struct Navigation {
    origin: NavigationOrigin,
    link_feedback: Option<super::LinkFeedback>,
    line: Option<usize>,
    navigation: FileNavigation,
    target: LeafId,
}
impl ViewState {
    pub(crate) fn image_source_host(&self, workspace: &WorkspaceKey) -> ImageSourceHost {
        let target = workspace.clone();
        ImageSourceHost::new(
            workspace_image_scope(workspace),
            self.image_load_sink(move || Some(target.clone())),
        )
    }

    pub(crate) fn image_source_host_dynamic(
        &self,
        resolve_workspace: impl Fn() -> Option<WorkspaceKey> + 'static,
    ) -> ImageSourceHost {
        let resolve = std::rc::Rc::new(resolve_workspace);
        let scope_resolve = resolve.clone();
        ImageSourceHost::with_dynamic_scope(
            "",
            std::rc::Rc::new(move || {
                scope_resolve()
                    .as_ref()
                    .map(workspace_image_scope)
                    .unwrap_or_default()
            }),
            self.image_load_sink(move || resolve()),
        )
    }

    fn image_load_sink(
        &self,
        resolve_workspace: impl Fn() -> Option<WorkspaceKey> + 'static,
    ) -> ImageLoadSink {
        let connection = self.connection.clone();
        let model = self.model;
        octarium_ui_files::view::files::register_image_loader(
            connection.is_some(),
            move || {
                let workspace = resolve_workspace()?;
                let root = model.with_untracked(|m| {
                    m.workspaces
                        .iter()
                        .find(|row| row.key == workspace)
                        .map(|row| row.root().to_path_buf())
                });
                Some((workspace, root))
            },
            move |workspace| {
                let lane = connection.as_ref()?.workspace_lane(workspace)?;
                Some(lane.requests().clone())
            },
        )
    }

    pub(crate) fn file_editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        #[cfg(test)]
        if let Some(editor) = self.fixture_editors.borrow().get(workspace) {
            return Some(editor.clone());
        }
        self.connection
            .as_ref()?
            .feature::<super::FilesHandle>()?
            .editor(workspace)
    }

    pub(crate) fn install_file_tree_preferences(
        &self,
        local: octarium_ui_settings::preferences::LocalStateHandle,
    ) {
        if let Some(files) = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<super::FilesHandle>())
        {
            files.install_preferences(std::sync::Arc::new(
                crate::preferences::LocalFileTreePreferences(local),
            ));
        }
    }
    pub(crate) fn cancel_file_preparation(&self) {
        self.terminal_focus.cancel();
        self.file_line_jump.set(None);
        if !self.file_activating.get_untracked() {
            self.file_navigation.borrow_mut().take();
        }
    }
    pub(crate) fn files_open_callback(&self) -> Open {
        let opening = self.clone();
        std::rc::Rc::new(move |scope, file| opening.active_content().open_file_intent(scope, file))
    }
    /// Submit from the owning leaf, never whichever window or pane last had focus.
    /// Resolve relative links on the daemon's project root, not the client CWD.
    pub(crate) fn open_file_link(
        &self,
        workspace: &WorkspaceKey,
        target: &FileTarget,
        feedback: Option<super::LinkFeedback>,
    ) -> bool {
        let result = (|| {
            let unavailable = || UiText::message(MessageId::ShellFilesUnavailable);
            if self.navigation_blocked() {
                return Err(UiText::message(MessageId::ShellFinishComposing));
            }
            let path = self
                .model
                .with_untracked(|m| {
                    if m.selected.as_ref() != Some(workspace)
                        || !matches!(m.status, crate::nsh::window::model::Status::Observing)
                    {
                        return None;
                    }
                    if target.path.is_absolute() {
                        return Some(target.path.clone());
                    }
                    let row = m.workspaces.iter().find(|row| &row.key == workspace)?;
                    Some(row.root().join(&target.path))
                })
                .ok_or_else(unavailable)?;
            let file = WorkspaceFileId::from_absolute_path(path).map_err(|_| unavailable())?;
            let scope = self
                .file_editor(workspace)
                .and_then(|editor| editor.view().scope)
                .ok_or_else(unavailable)?;
            self.activate();
            self.open_file_intent(scope, file)?;
            if let Some(nav) = self.file_navigation.borrow_mut().as_mut() {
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
    fn fresh_file_origin(&self, origin: &NavigationOrigin, navigation: &FileNavigation) -> bool {
        let (leaf_present, active_leaf) = self
            .topology
            .with_untracked(|topology| (topology.contains(origin.leaf), topology.active()));
        self.model.with_untracked(|model| {
            (self.file_navigation_registration.origin_is_current)(
                navigation,
                origin,
                OriginObservation {
                    navigation_blocked: self.navigation_blocked(),
                    request: model.request,
                    workspace: model.selected.as_ref(),
                    leaf_present,
                    active_leaf,
                    leaf_selection: &|| {
                        let leaf = self.for_leaf(origin.leaf.0);
                        (
                            leaf.leaf_close_locked(),
                            leaf.selection_revision.get_untracked(),
                        )
                    },
                },
            )
        })
    }
    fn file_error(&self, error: String) {
        self.model.update(|m| m.error = Some(error));
    }
    fn admit_file_origin(&self, scope: &FilesScope, file: &WorkspaceFileId) -> Result<(), UiText> {
        if self.navigation_blocked() {
            return Err(UiText::message(MessageId::ShellFinishComposing));
        }
        if !self.model.with_untracked(|m| {
            m.selected.as_ref() == Some(&scope.workspace) && m.request == scope.request
        }) {
            return Err(UiText::message(MessageId::ShellFilesUnavailable));
        }
        // Check same-workspace editor source owners before asking the actor to prepare.
        if self
            .plan_pane_navigation(PaneItem::file(file.clone()))
            .is_none()
        {
            return Err(UiText::message(MessageId::ShellFilesUnavailable));
        }
        Ok(())
    }
    fn open_file_intent(&self, scope: FilesScope, file: WorkspaceFileId) -> Result<(), UiText> {
        self.admit_file_origin(&scope, &file)?;
        let editor = self
            .file_editor(&scope.workspace)
            .ok_or_else(|| UiText::message(MessageId::ShellEditorUnavailable))?;
        let navigation = (self.file_navigation_registration.open)(editor, scope);
        self.prepare_file_navigation(navigation, file, false)
    }
    fn capture_file_origin(&self, navigation: FileNavigation, restoring: bool) -> Navigation {
        Navigation {
            origin: NavigationOrigin {
                leaf: self.leaf_id(),
                restoring,
                revision: self.selection_revision.get_untracked(),
            },
            navigation,
            link_feedback: None,
            line: None,
            target: self.leaf_id(),
        }
    }
    fn prepare_file_navigation(
        &self,
        mut navigation: FileNavigation,
        file: WorkspaceFileId,
        restoring: bool,
    ) -> Result<(), UiText> {
        (self.file_navigation_registration.prepare)(&mut navigation, file)?;
        self.file_line_jump.set(None);
        *self.file_navigation.borrow_mut() = Some(self.capture_file_origin(navigation, restoring));
        Ok(())
    }
    pub(crate) fn select_file(&self, file: WorkspaceFileId) {
        if self
            .plan_pane_navigation(PaneItem::file(file.clone()))
            .is_none()
        {
            return;
        }
        let Some(workspace) = self.model.with_untracked(|m| m.selected.clone()) else {
            return;
        };
        let Some(editor) = self.file_editor(&workspace) else {
            return;
        };
        let Some((navigation, opened)) =
            (self.file_navigation_registration.observed)(editor, &file)
        else {
            return;
        };
        self.activate();
        let Some(opened) = opened else {
            // A logical tab uses the same placement and activation as opening from Files.
            let _ = self.open_file_intent(navigation.scope().clone(), file);
            return;
        };
        let mut nav = self.capture_file_origin(navigation, false);
        self.activate();
        if self.begin_file_activation(&mut nav, opened, false) {
            *self.file_navigation.borrow_mut() = Some(nav);
        }
    }
    pub(super) fn restore_selected_file(&self, navigation: FileNavigation, file: WorkspaceFileId) {
        if self.admit_file_origin(navigation.scope(), &file).is_ok() {
            let _ = self.prepare_file_navigation(navigation, file, true);
        }
    }
    fn begin_file_activation(
        &self,
        nav: &mut Navigation,
        opened: OpenedFile,
        focus_owner: bool,
    ) -> bool {
        if !self.fresh_file_origin(&nav.origin, &nav.navigation) {
            return false;
        }
        let result = (self.file_navigation_registration.activate)(
            &mut nav.navigation,
            opened,
            WindowActivation {
                origin: &nav.origin,
                focus_owner,
                existing_owner: &|scope, file| {
                    self.placements.with_untracked(|p| p.resources.iter().find_map(|(r, owner)| {
                        (r.workspace == scope.workspace && matches!(&r.identity,
                            crate::nsh::window::pane::placement::ResourceIdentity::File { file: existing, .. } if existing == file)).then_some(*owner)
                    }))
                },
                can_place: &|target, file| {
                    self.for_leaf(target.0)
                        .plan_pane_navigation(PaneItem::file(file.clone()))
                        .is_some()
                },
            },
        );
        match result {
            Ok(Some(target)) => {
                self.file_activating.set(true);
                nav.target = target;
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.file_error(error);
                false
            }
        }
    }
    pub(super) fn poll_file_navigation(&self) {
        let Some(mut nav) = self.file_navigation.borrow_mut().take() else {
            return;
        };
        let effect = (self.file_navigation_registration.poll)(
            &mut nav.navigation,
            WindowTick {
                origin_is_current: &|navigation| self.fresh_file_origin(&nav.origin, navigation),
                release_activation: &|| self.file_activating.set(false),
            },
        );
        match effect {
            WindowNavigationEffect::Wait => {
                *self.file_navigation.borrow_mut() = Some(nav);
            }
            WindowNavigationEffect::Activate(opened) => {
                if self.begin_file_activation(&mut nav, opened, true) {
                    *self.file_navigation.borrow_mut() = Some(nav);
                }
            }
            WindowNavigationEffect::Publish(opened) => self.publish_file_activation(nav, opened),
            WindowNavigationEffect::Report(error) => self.file_error(error),
            WindowNavigationEffect::Discard => {}
        }
    }

    fn publish_file_activation(&self, nav: Navigation, opened: OpenedFile) {
        let owner = self.for_leaf(nav.target.0);
        let Some(plan) = owner.plan_pane_navigation(PaneItem::file(opened.file.clone())) else {
            return;
        };
        if nav.origin.restoring {
            nsh_core::prelude::batch(|| {
                self.placements.set(plan);
                owner.primary_surface.set(false);
            });
            return;
        }
        nsh_core::prelude::batch(|| {
            owner.publish_pane_navigation(plan);
            self.file_opened.update(|seq| *seq += 1);
            if let Some(line) = nav.line {
                self.file_line_jump.set(Some(DocumentLineJump {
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

fn workspace_image_scope(workspace: &WorkspaceKey) -> nsh_core::element::SharedString {
    format!(
        "{}:{}",
        workspace.backend.as_str(),
        workspace.workspace.as_str()
    )
    .into()
}
