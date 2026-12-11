//! Client registration for the shared Dock tab strip.
//!
//! This module answers what a tab *is*: its captured identity, its label, its
//! command inventory and its drag admission. The strip, the rows, the close
//! target and the panel menus live in `octarium_ui_window::dock::tabs`.
use crate::nsh::window::feature_states;
use std::{cell::RefCell, rc::Rc};

use nsh_base::ButtonElement;
use nsh_core::prelude::*;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_i18n::message::MessageId;
use octarium_ui_sessions::reading::row::SessionRow;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::{
    dock::tabs::{DockStripHost, DockTabRow, DockTabs},
    window::tab::activity::Outcome,
};

use crate::nsh::{
    ui::shell::layout::Layout,
    window::{
        ViewState, model::Model, pane::projection::Pane, tab_activity::Indicator, tabs::TabCopy,
    },
};
use octarium_ui_window::plugin::TabItem;

#[derive(Clone, PartialEq)]
struct Identity {
    key: SessionKey,
    request: u64,
    service: Option<ServiceId>,
    incarnation: Option<u64>,
}
impl Identity {
    fn capture(item: &TabItem, model: &Model, rows: &[SessionRow]) -> Option<Self> {
        let key = octarium_ui_sessions::window::identity::key(item)?;
        let mut matches = rows.iter().filter(|row| &row.key == key);
        let row = matches.next()?;
        matches.next().is_none().then(|| Self {
            key: key.clone(),
            request: model.request,
            service: model.service.clone(),
            incarnation: row.incarnation,
        })
    }

    fn present(&self, model: &Model, rows: &[SessionRow]) -> bool {
        model.connected
            && model.request == self.request
            && model.service == self.service
            && self
                .service
                .as_ref()
                .is_some_and(|service| service.backend == self.key.workspace.backend)
            && model.selected.as_ref() == Some(&self.key.workspace)
            && {
                let mut matches = rows.iter().filter(|row| row.key == self.key);
                matches
                    .next()
                    .is_some_and(|row| row.incarnation == self.incarnation)
                    && matches.next().is_none()
            }
    }
}
// Menus can outlive the frame that opened them. Admission is fenced
// again at dispatch, never against whichever workspace happens to be current.
#[derive(Clone, PartialEq)]
struct MenuScope {
    workspace: Option<WorkspaceKey>,
    request: u64,
    service: Option<ServiceId>,
}
impl MenuScope {
    fn capture(model: &Model) -> Self {
        Self {
            workspace: model.selected.clone(),
            request: model.request,
            service: model.service.clone(),
        }
    }
    fn present(&self, model: &Model) -> bool {
        self.workspace.is_some()
            && model.selected == self.workspace
            && model.request == self.request
            && model.service == self.service
    }
}
#[derive(Clone, PartialEq)]
struct TabRow {
    item: TabItem,
    scope: MenuScope,
    title: String,
    close_title: String,
    accessibility: String,
    dirty: bool,
    identity: Option<Identity>,
    indicator: Indicator,
}

impl TabRow {
    /// A row whose item already left the pane. It renders disabled so a
    /// delayed menu event cannot act on it.
    fn gone(item: TabItem) -> Self {
        Self {
            item,
            scope: MenuScope {
                workspace: None,
                request: 0,
                service: None,
            },
            title: String::new(),
            close_title: String::new(),
            accessibility: String::new(),
            dirty: false,
            identity: None,
            indicator: Indicator::default(),
        }
    }
}

#[cfg(test)]
pub(in crate::nsh) fn session_tab_presentation(
    _state: &ViewState,
    key: &SessionKey,
) -> (
    String,
    Option<&'static octarium_ui_theme::brand::AgentMark>,
    bool,
) {
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    let saved = feature_states()
        .sessions()
        .saved_session_tab_labels
        .get_untracked();
    let cached = saved
        .as_ref()
        .filter(|(workspace, _)| workspace == &key.workspace)
        .and_then(|(_, labels)| labels.get(&key.session.0));
    let row = feature_states()
        .sessions_store()
        .and_then(|store| octarium_ui_sessions::store::row(store, key));
    let facts = feature_states()
        .sessions_store()
        .map(|store| octarium_ui_sessions::store::tab_facts(store, key, cached));
    let tab = octarium_ui_sessions::window::tab::SessionTab {
        facts: facts.unwrap_or_default(),
        state: row.as_ref().map(|row| row.state.clone()),
        status: None,
        copy: Some(copy.read_only()),
    };
    (tab.parts().title, tab.agent(), row.is_some())
}

/// One leaf's registered tab strip.
#[derive(Clone)]
struct Strip {
    state: ViewState,
    pane: Pane,
    layout: Layout,
    rows: Memo<Vec<TabRow>>,
    copy: TabCopy,
    interactive: Memo<bool>,
}

impl Strip {
    fn status(&self, key: TabItem) -> Memo<StatusLight> {
        let rows = self.rows;
        computed(move || {
            rows.with(|rows| {
                rows.iter()
                    .find(|row| row.item == key)
                    .map_or(StatusLight::Normal, |row| row.indicator.status)
            })
        })
    }
}

impl DockStripHost for Strip {
    type Key = TabItem;

    fn keys(&self) -> Memo<Vec<TabItem>> {
        let rows = self.rows;
        computed(move || rows.with(|rows| rows.iter().map(|row| row.item.clone()).collect()))
    }

    fn row(&self, key: TabItem) -> Memo<DockTabRow> {
        let rows = self.rows;
        let selected = self.pane.selected();
        let active = self.state.is_active();
        let state = self.state.clone();
        computed(move || {
            let Some(row) = rows.with(|rows| rows.iter().find(|row| row.item == key).cloned())
            else {
                return DockTabRow::unavailable(String::new());
            };
            let rows = feature_states()
                .sessions_store()
                .map(octarium_ui_sessions::store::rows)
                .unwrap_or_default();
            let unavailable = !state.model.with(|model| row.scope.present(model))
                || row.identity.as_ref().is_some_and(|identity| {
                    !state.model.with(|model| identity.present(model, &rows))
                });
            DockTabRow {
                title: row.title,
                close_title: row.close_title,
                accessibility: row.accessibility,
                dirty: row.dirty,
                selected: selected.with(|selected| selected.as_ref() == Some(&row.item)),
                active: active.get(),
                disabled: false,
                close_disabled: crate::nsh::window::kinds::closes_with_captured_identity(
                    &state,
                    &row.item.kind(),
                ) && row.identity.is_none(),
                unavailable,
            }
        })
    }

    fn decoration(&self, key: TabItem) -> AnyElement {
        let state = self.state.clone();
        let copy = self.copy;
        let status = self.status(key.clone());
        dynamic(move || {
            crate::nsh::window::kinds::tab(&state, &key, Some(status), Some(copy))
                .map_or_else(|| view().into_element(), |tab| tab.decoration)
        })
        .into_element()
    }

    fn register_tab(&self, key: TabItem, element: ElementRef) {
        self.state
            .dock_drag
            .register_tab(self.state.leaf_id(), key, element);
    }

    fn reveal(&self, key: TabItem) {
        if let Some(element) = self
            .state
            .dock_drag
            .tab_ref(self.state.leaf_id(), Some(&key))
        {
            element.reveal(nsh_core::RevealOptions::default().animated(false));
        }
    }

    fn select(&self, key: TabItem) {
        self.pane.select(key);
    }

    fn close(&self, key: TabItem) {
        self.pane.close(&key);
    }

    fn wrap(&self, key: TabItem, element: ElementRef, button: ButtonElement) -> AnyElement {
        let state = self.state.clone();
        let rows = self.rows;
        let row_key = key.clone();
        let row = computed(move || {
            rows.with(|rows| {
                rows.iter()
                    .find(|row| row.item == row_key)
                    .cloned()
                    .unwrap_or_else(|| TabRow::gone(row_key.clone()))
            })
        });
        let dragged_key = key.clone();
        let dragged = crate::nsh::window::drag::tab(
            state.clone(),
            self.interactive,
            move || dragged_key.clone(),
            button,
        );
        commands::context(
            state,
            self.pane.clone(),
            row,
            self.layout.compact,
            (element, self.interactive),
            dragged,
            self.copy,
        )
        .into_element()
    }

    fn add_menu(&self) -> Vec<AnyElement> {
        let scope = self.state.model.with_untracked(MenuScope::capture);
        let entries = crate::nsh::window::kinds::add_menu(&self.state);
        octarium_ui_window::dock::menu::render(entries, self.copy, {
            let state = self.state.clone();
            move |kind, id| {
                if state.model.with_untracked(|model| scope.present(model)) {
                    crate::nsh::window::kinds::menu_action(&state, kind, id);
                }
            }
        })
    }

    fn options_menu(&self, popup: octarium_ui_theme::occlusion::Popup) -> Vec<AnyElement> {
        options_menu(
            self.state.clone(),
            self.pane.clone(),
            self.rows,
            self.layout.compact,
            self.copy,
            popup,
        )
    }

    fn menu_blocked(&self) -> bool {
        self.state.navigation_blocked()
    }

    fn create_unavailable(&self) -> Memo<bool> {
        let model = self.state.model;
        computed(move || model.with(|model| model.selected.is_none()))
    }
}

pub(crate) fn tabs(
    state: ViewState,
    layout: Layout,
    pane: Pane,
    interactive: Memo<bool>,
    copy: TabCopy,
) -> impl IntoElement {
    let model = state.model;
    let items = pane.items();
    let activity = state.clone();
    let stores = feature_states().sessions_store();
    let rows = computed(move || {
        items.with(|items| {
            model.with(|model| {
                let session_rows = stores
                    .map(octarium_ui_sessions::store::rows)
                    .unwrap_or_default();
                items
                    .iter()
                    .map(|item| {
                        let (title, close_title, accessibility, dirty) =
                            crate::nsh::window::kinds::tab(&activity, item, None, Some(copy))
                                .map(|tab| {
                                    (tab.title, tab.close_title, tab.accessibility, tab.dirty)
                                })
                                .unwrap_or_default();
                        let indicator = model
                            .selected
                            .as_ref()
                            .map_or(Indicator::default(), |workspace| {
                                activity.tab_indicator(workspace, item)
                            });
                        let accessibility = tab_label(copy, &accessibility, indicator);
                        TabRow {
                            item: item.clone(),
                            scope: MenuScope::capture(model),
                            title,
                            close_title,
                            accessibility,
                            dirty,
                            identity: Identity::capture(item, model, &session_rows),
                            indicator,
                        }
                    })
                    .collect::<Vec<_>>()
            })
        })
    });
    let compact = layout.compact;
    let host = Strip {
        state,
        pane,
        layout,
        rows,
        copy,
        interactive,
    };
    octarium_ui_window::dock::tabs::tabs(DockTabs {
        host,
        interactive,
        compact,
        copy,
    })
}

/// Capture a menu's original targets once per opening. Every command still
/// revalidates its transaction before dispatch.
fn options_menu(
    options_state: ViewState,
    options: Pane,
    rows: Memo<Vec<TabRow>>,
    compact: Memo<bool>,
    copy: TabCopy,
    popup: octarium_ui_theme::occlusion::Popup,
) -> Vec<AnyElement> {
    let current = options.selected().get_untracked();
    let row = rows.with_untracked(|rows| {
        rows.iter()
            .find(|row| Some(&row.item) == current.as_ref())
            .cloned()
    });
    match row {
        Some(row) => {
            let trigger = options_state
                .dock_drag
                .tab_ref(options_state.leaf_id(), Some(&row.item));
            commands::inventory(
                options_state,
                options,
                row,
                true,
                trigger,
                copy,
                popup,
                compact,
            )
        }
        None => vec![
            octarium_ui_window::menu::action("close", tr(copy, MessageId::ShellCloseCurrentTab))
                .disabled(true)
                .into_element(),
        ],
    }
}

fn split_icon(edge: octarium_ui_window::dock::tiling::Edge) -> &'static str {
    use octarium_ui_window::dock::tiling::Edge;
    match edge {
        Edge::Left => "panel-left",
        Edge::Right => "panel-right",
        Edge::Top => "arrow-up",
        Edge::Bottom => "panel-bottom",
    }
}

fn tab_edges() -> [(octarium_ui_window::dock::tiling::Edge, MessageId); 4] {
    use octarium_ui_window::dock::tiling::Edge;
    [
        (Edge::Left, MessageId::WorkspaceSplitTabLeft),
        (Edge::Right, MessageId::WorkspaceSplitTabRight),
        (Edge::Top, MessageId::WorkspaceSplitTabTop),
        (Edge::Bottom, MessageId::WorkspaceSplitTabBottom),
    ]
}

fn tr(copy: TabCopy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

/// Failure is announced; running is conveyed by the live light and the
/// conversation itself, so it does not stack onto every tab name.
fn tab_label(copy: TabCopy, accessibility: &str, indicator: Indicator) -> String {
    let mut label = accessibility.to_owned();
    if indicator.status == StatusLight::Error {
        label.push_str(" · ");
        label.push_str(&tr(copy, MessageId::NavigatorStatusError));
    }
    if let Some(outcome) = indicator.unread {
        let result = match outcome {
            Outcome::Success => MessageId::TerminalAgentTurnEnded,
            Outcome::Error => MessageId::TerminalAgentTurnFailed,
        };
        label.push_str(" · ");
        label.push_str(&tr(copy, result));
        label.push_str(" · ");
        label.push_str(&tr(copy, MessageId::SessionUnreadActivity));
    }
    label
}
mod commands;

#[cfg(test)]
mod tests;
