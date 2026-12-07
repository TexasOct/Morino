//! Build registered tabs from the pane item's identity and the host's current facts.
use std::collections::HashMap;

use octarium_ui_files::view::editor::FileTabLabel;
use octarium_ui_git::view::git::tab::GitPaneItem;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::window::tab::Tab;

use super::*;
use octarium_ui_terminal::view::TabProjection as Projection;

type Locale = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

pub(super) struct Context<'a> {
    pub(super) state: &'a ViewState,
    pub(super) copy: Locale,
    pub(super) model: &'a Model,
    pub(super) saved_session_labels: Option<&'a (
        octarium_api::WorkspaceKey,
        Rc<crate::nsh::window::SessionTabLabels>,
    )>,
    pub(super) file_label: Option<&'a FileTabLabel>,
    pub(super) terminals: ReadSignal<HashMap<u64, Projection>>,
}

/// Build the tab from the registered kind, then hand back only the `Tab`
/// capability the Dock needs.
pub(super) fn tab<'a>(
    item: &'a PaneItem,
    cx: &Context<'_>,
    status: Option<Memo<StatusLight>>,
) -> Option<Box<dyn Tab + 'a>> {
    if item.as_git().is_some() {
        let host = cx
            .model
            .git
            .scope
            .clone()
            .map(|scope| Box::new(scope) as Box<dyn std::any::Any>);
        return crate::nsh::window::kinds::tab(cx.state, item.kind(), item.identity(), host);
    }
    let host: Box<dyn std::any::Any> = if item.as_browser().is_some() {
        Box::new(cx.copy)
    } else if let Some(key) = item.as_session() {
        let cached = cx
            .saved_session_labels
            .filter(|(workspace, _)| workspace == &key.workspace)
            .and_then(|(_, labels)| labels.get(&key.session.0));
        Box::new(octarium_ui_sessions::tab::TabHost {
            facts: cx.model.session_tab_facts(key, cached),
            state: cx
                .model
                .sessions
                .iter()
                .find(|row| &row.key == key)
                .map(|row| row.state.clone()),
            status,
            copy: Some(cx.copy),
        })
    } else if let Some(file) = item.as_file() {
        Box::new(octarium_ui_files::view::files::TabHost {
            label: cx
                .file_label
                .filter(|_| cx.model.active_file.as_ref() == Some(file))
                .cloned(),
            connected: cx.model.connected,
            copy: Some(cx.copy),
        })
    } else {
        let request = item.as_terminal()?;
        Box::new(octarium_ui_terminal::view::TabHost {
            projection: cx
                .terminals
                .with(|bindings| bindings.get(&request).cloned()),
            agent_kind: None,
            status,
            copy: Some(cx.copy),
        })
    };
    crate::nsh::window::kinds::tab(cx.state, item.kind(), item.identity(), Some(host))
}

pub(super) fn decoration(
    item: &PaneItem,
    cx: &Context<'_>,
    status: Memo<StatusLight>,
) -> AnyElement {
    tab(item, cx, Some(status)).map_or_else(|| view().into_element(), |tab| tab.decoration())
}
