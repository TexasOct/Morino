//! Workspace window mount plugins bridging Runtime feature handles into `ViewState`.
use crate::nsh::window::feature_states;

use super::*;

mod files_api;

impl ViewState {
    pub(crate) fn git_submit(&self) -> octarium_ui_git::view::git::Submit {
        self.connection
            .as_ref()
            .and_then(|connection| connection.feature::<octarium_ui_git::runtime::GitHandle>())
            .map(|git| git.submit_callback())
            .unwrap_or_else(octarium_ui_git::view::git::unavailable_submit)
    }

    /// The three commands a Git body asks for, answered by this window.
    pub(crate) fn register_feature_events(&self) {
        self.register_session_placement_events();
        self.register_window_queries();
    }

    /// Generic window questions a feature asks through the bus.
    fn register_window_queries(&self) {
        use octarium_ui_window::plugin::{SelectedTab, TabOpen, TabPlacement, TabSelected};

        let selected = self.clone();
        self.bus
            .request::<SelectedTab, Option<octarium_ui_window::plugin::TabItem>>(Rc::new(
                move |ask: &SelectedTab| {
                    crate::nsh::window::pane::projection::Pane::new(&selected.for_leaf(ask.leaf.0))
                        .selected()
                        .get_untracked()
                },
            ));
        let placement = self.clone();
        self.bus.request::<TabPlacement, Option<(
            octarium_api::WorkspaceKey,
            octarium_ui_window::dock::tiling::LeafId,
        )>>(Rc::new(move |ask: &TabPlacement| {
            placement.placements.with_untracked(|placements| {
                placements
                    .destinations
                    .iter()
                    .find_map(|((workspace, leaf), tabs)| {
                        tabs.items
                            .contains(&ask.item)
                            .then(|| (workspace.clone(), *leaf))
                    })
            })
        }));
        let tab_selected = self.clone();
        self.bus
            .request::<TabSelected, bool>(Rc::new(move |ask: &TabSelected| {
                tab_selected.placements.with_untracked(|placements| {
                    placements
                        .destinations
                        .values()
                        .any(|tabs| tabs.selected.as_ref() == Some(&ask.item))
                })
            }));
        let open = self.clone();
        self.bus
            .request::<TabOpen, bool>(Rc::new(move |ask: &TabOpen| {
                open.placements.with_untracked(|placements| {
                    placements
                        .destinations
                        .iter()
                        .any(|((workspace, _), tabs)| {
                            workspace == &ask.workspace
                                && tabs.items.iter().any(|item| item.kind() == ask.kind)
                        })
                })
            }));
    }
}

mod browser;
mod sessions;

impl ViewState {
    pub(crate) fn image_source_host(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> octarium_ui_text::markdown::ImageSourceHost {
        octarium_ui_files::window::image_source_host(&self.files_window_api(), workspace)
    }

    pub(crate) fn image_source_host_dynamic(
        &self,
        resolve_workspace: impl Fn() -> Option<octarium_api::WorkspaceKey> + 'static,
    ) -> octarium_ui_text::markdown::ImageSourceHost {
        octarium_ui_files::window::image_source_host_dynamic(
            &self.files_window_api(),
            resolve_workspace,
        )
    }

    pub(crate) fn file_editor(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<octarium_ui_files::editor::Editor> {
        #[cfg(test)]
        if let Some(editor) = self.fixture_editors.borrow().get(workspace) {
            return Some(editor.clone());
        }
        self.connection
            .as_ref()?
            .feature::<octarium_ui_files::runtime::FilesHandle<crate::RemoteWorkspace>>()?
            .editor(workspace)
    }

    pub(crate) fn install_file_tree_preferences(
        &self,
        local: octarium_ui_settings::preferences::LocalStateHandle,
    ) {
        if let Some(files) = self.connection.as_ref().and_then(|connection| {
            connection.feature::<octarium_ui_files::runtime::FilesHandle<crate::RemoteWorkspace>>()
        }) {
            files.install_preferences(std::sync::Arc::new(
                crate::preferences::LocalFileTreePreferences(local),
            ));
        }
    }

    pub(crate) fn cancel_file_preparation(&self) {
        feature_states()
            .files()
            .cancel_preparation(&self.files_window_api());
    }

    pub(crate) fn files_open_callback(&self) -> octarium_ui_files::view::files::Open {
        feature_states()
            .files()
            .window()
            .open_callback(&self.files_window_api())
    }

    pub(crate) fn open_file_link(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        target: &octarium_ui_text::markdown::FileTarget,
        feedback: Option<LinkFeedback>,
    ) -> bool {
        feature_states().files().open_file_link(
            &self.files_window_api(),
            workspace,
            target,
            feedback,
        )
    }

    pub(crate) fn select_file(&self, file: octarium_domain::workspace::WorkspaceFileId) {
        feature_states()
            .files()
            .select_file(&self.files_window_api(), file);
    }

    pub(in crate::nsh::window) fn restore_selected_file(
        &self,
        navigation: octarium_ui_files::editor::FileNavigation,
        file: octarium_domain::workspace::WorkspaceFileId,
    ) {
        feature_states()
            .files()
            .restore_selected_file(&self.files_window_api(), navigation, file);
    }

    pub(in crate::nsh::window) fn poll_file_navigation(&self) {
        feature_states()
            .files()
            .poll_navigation(&self.files_window_api());
    }

    pub(crate) fn file_name_visible(&self) -> bool {
        feature_states().files().window().create_name_visible()
    }

    #[cfg(test)]
    pub(crate) fn prepare_file_name(
        &self,
        capture: octarium_ui_files::runtime::FileCreateCapture,
        key: octarium_ui_files::TreeProjectionKey,
        trigger: ElementRef,
    ) -> Result<(), octarium_api::BackendError> {
        feature_states()
            .files()
            .prepare_file_name(&self.files_window_api(), capture, key, trigger)
    }

    pub(crate) fn files_create_callback(&self) -> octarium_ui_files::view::files::Create {
        feature_states()
            .files()
            .create_callback(&self.files_window_api())
    }

    pub(in crate::nsh::window) fn poll_file_name(&self) {
        feature_states()
            .files()
            .poll_create_name(&self.files_window_api());
    }

    pub(crate) fn file_mutation_visible(&self) -> bool {
        feature_states().files().window().mutation_visible()
    }

    pub(crate) fn files_mutate_callbacks(
        &self,
    ) -> octarium_ui_files::view::files::ResourceMutators {
        feature_states()
            .files()
            .mutate_callbacks(&self.files_window_api())
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: octarium_ui_files::browser::FilesScope,
        file: octarium_domain::workspace::WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), octarium_i18n::message::UiText> {
        feature_states().files().begin_tab_rename(
            &self.files_window_api(),
            scope,
            file,
            trigger,
            guard,
        )
    }
}
