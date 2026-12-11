//! One captured command inventory for tab context menus and the pane header.
//! Opening it never activates a tab. Splits reuse the existing move transaction.
use crate::nsh::window::feature_states;
use crate::nsh::window::tab_ext::TabExt;
use octarium_ui_theme::style::dimension;
use octarium_ui_window::menu;

use super::*;
use crate::nsh::window::pane::placement::ResourcePlacementId;

#[derive(Clone)]
struct Target {
    row: TabRow,
    resource: Option<ResourcePlacementId>,
    terminal_projected: bool,
    rename: Option<crate::nsh::window::rename::SessionCapture>,
    file_rename_scope: Option<octarium_ui_files::browser::FilesScope>,
}

#[cfg(test)]
#[test]
fn rename_inventory_does_not_rebind_a_stale_tab() {
    use super::tests::commands::{run, ui};

    run(&mut ui(), |state| {
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        let (item, scope, identity) = state.model.with_untracked(|model| {
            let item = octarium_ui_sessions::window::identity::item(&rows[0].key.clone());
            let scope = MenuScope::capture(model);
            let identity = Identity::capture(&item, model, &rows);
            (item, scope, identity)
        });
        let row = TabRow {
            item,
            scope,
            identity,
            title: String::new(),
            close_title: String::new(),
            accessibility: String::new(),
            dirty: false,
            indicator: Indicator::default(),
        };
        assert!(Target::capture(&state, row.clone()).rename.is_some());
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].incarnation = Some(2);
            });
        }
        assert!(Target::capture(&state, row).rename.is_none());
    });
}

impl Target {
    fn capture(state: &ViewState, row: TabRow) -> Self {
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        let rename = state.model.with_untracked(|model| {
            let id = Identity::capture(&row.item, model, &rows)?;
            // A delayed menu event must not grant the old tab a new identity.
            if row.identity.as_ref() != Some(&id) || !id.present(model, &rows) {
                return None;
            }
            Some(crate::nsh::window::rename::SessionCapture {
                request: id.request,
                service: id.service?,
                session: id.key,
                opening_incarnation: id.incarnation?,
            })
        });
        let resource = state.observed_drag_resource(&row.item);
        let file_rename_scope = resource
            .as_ref()
            .filter(|_| row.item.as_file().is_some())
            .and_then(|resource| {
                feature_states()
                    .files()
                    .host()
                    .active_editor(&resource.workspace)
                    .map(|(_, scope)| scope)
                    .filter(|scope| scope.request == row.scope.request)
            });
        Self {
            rename,
            file_rename_scope,
            resource,
            terminal_projected: octarium_ui_terminal::kernel::TerminalTabs::request(&row.item)
                .is_some_and(|id| {
                    feature_states()
                        .terminal()
                        .mounts()
                        .projections()
                        .with_untracked(|p| p.contains_key(&id))
                }),
            row,
        }
    }

    fn file_rename_current(&self, state: &ViewState, pane: &Pane) -> bool {
        self.file_rename_scope.as_ref().is_some_and(|scope| {
            state.model.with(|model| model.connected)
                && feature_states()
                    .files()
                    .host()
                    .active_editor(&scope.workspace)
                    .is_some_and(|(_, current)| &current == scope)
        }) && self.present(state, pane)
    }

    fn present(&self, state: &ViewState, pane: &Pane) -> bool {
        if state.navigation_blocked()
            || state.leaf_close_locked()
            || !state.topology.with(|t| t.contains(state.leaf_id()))
            || !state.model.with(|m| self.row.scope.present(m))
            || !pane.items().with(|items| items.contains(&self.row.item))
        {
            return false;
        }
        // Only rows with a backend identity (sessions) are fenced by it; a
        // terminal row has none and stays targetable.
        if let Some(identity) = &self.row.identity {
            let rows = feature_states()
                .sessions_store()
                .map(octarium_ui_sessions::store::rows)
                .unwrap_or_default();
            if !state.model.with(|m| identity.present(m, &rows)) {
                return false;
            }
        }
        if let Some(resource) = &self.resource {
            if !state
                .observed_drag_resource(&self.row.item)
                .is_some_and(|current| {
                    crate::nsh::window::kinds::same_close_owner(state, &current, resource)
                })
                || !state.placements.with(|p| {
                    p.resources.iter().any(|(current, leaf)| {
                        *leaf == state.leaf_id()
                            && crate::nsh::window::kinds::same_close_owner(state, current, resource)
                    })
                })
            {
                return false;
            }
        } else if let Some(file) = self.row.item.as_file() {
            // Logical restored files can close without mounting an editor, but
            // must not acquire the authority of a subsequently opened document.
            if self
                .row
                .scope
                .workspace
                .as_ref()
                .is_some_and(|workspace| feature_states().files().is_unopened(workspace, file))
            {
                return false;
            }
        }
        let projected = !self.terminal_projected
            || octarium_ui_terminal::kernel::TerminalTabs::request(&self.row.item).is_some_and(
                |id| {
                    feature_states()
                        .terminal()
                        .mounts()
                        .projections()
                        .with(|p| {
                            p.get(&id)
                                .is_some_and(|projection| projection.request == id)
                        })
                },
            );
        projected
    }
}

pub(super) fn context(
    state: ViewState,
    pane: Pane,
    row: Memo<TabRow>,
    compact: Memo<bool>,
    presentation: (ElementRef, Memo<bool>),
    button: impl IntoElement,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let (trigger, interactive) = presentation;
    let open = signal(false);
    let popup = octarium_ui_theme::occlusion::Popup::new();
    let opening_popup = popup.clone();
    let opened = popup.clone();
    let closed = popup.clone();
    let canceled = popup.clone();
    let positioned = popup.clone();
    let blocked = state.clone();
    let revoke = state.clone();
    let opening = state.clone();
    // Starting composition revokes an already open popup, not just its trigger.
    effect(move || {
        if (!interactive.get() || revoke.navigation_blocked()) && open.get() {
            open.set(false);
        }
    });
    let content_height = signal(None::<f32>);
    octarium_ui_theme::occlusion::context_menu(move |event| {
        if let nsh_base::ContextMenuEvents::Position(_, bounds, _) = event {
            positioned.set_bounds(bounds);
        }
    })
    .open(move || Some(open.get()))
    .on_open_change(move |event: &nsh_base::ContextMenuEvents| {
        if let nsh_base::ContextMenuEvents::OpenChange(next, _) = event {
            let next = *next && interactive.get_untracked() && !opening.navigation_blocked();
            opening_popup.open_change(next);
            open.set(next);
        }
    })
    .on_open(move || opened.opened())
    .on_close(move || closed.closed())
    .on_cancel(move || canceled.canceled())
    .disabled(move || blocked.navigation_blocked())
    .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
    .popup_style(move |s| {
        octarium_ui_window::menu::fit_menu_popup_style(
            s,
            content_height,
            dimension::MENU_MIN_WIDTH,
            320.0,
        )
    })
    .trigger(button)
    // The popup-content owner retains this lease through animated exit.
    .child(popup.guard())
    .child(dynamic(move || {
        // The lazy context-menu child is mounted once per opening. Do not
        // read the live row in any of the resulting command callbacks.
        octarium_ui_window::menu::fit_menu_body(content_height).children(untracked(|| {
            inventory(
                state.clone(),
                pane.clone(),
                row.get_untracked(),
                false,
                Some(trigger),
                copy,
                popup.clone(),
                compact,
            )
        }))
    }))
}

#[allow(clippy::too_many_arguments)] // The tab, anchor and presentation context are independent inputs.
pub(super) fn inventory(
    state: ViewState,
    pane: Pane,
    row: TabRow,
    header: bool,
    trigger: Option<ElementRef>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
    popup: octarium_ui_theme::occlusion::Popup,
    compact: Memo<bool>,
) -> Vec<AnyElement> {
    let target = Target::capture(&state, row);
    let close_state = state.clone();
    let close_pane = pane.clone();
    let close_target = target.clone();
    let disabled_state = state.clone();
    let disabled_pane = pane.clone();
    let disabled_target = target.clone();
    let mut items = vec![
        menu::action(
            "close",
            tr(
                copy,
                if header {
                    MessageId::ShellCloseCurrentTab
                } else {
                    MessageId::WorkspaceCloseTab
                },
            ),
        )
        .disabled(move || !disabled_target.present(&disabled_state, &disabled_pane))
        .on_select(move || {
            if close_target.present(&close_state, &close_pane) {
                close_pane.close(&close_target.row.item);
            }
        })
        .into_element(),
    ];
    if octarium_ui_terminal::kernel::TerminalTabs::request(&target.row.item).is_some()
        || target.row.item.as_file().is_some()
        || octarium_ui_sessions::window::identity::key(&target.row.item).is_some()
    {
        let available = state.clone();
        let available_pane = pane.clone();
        let captured = target.clone();
        let action = state.clone();
        let action_pane = pane.clone();
        let original = target.clone();
        let unavailable = trigger.is_none();
        items.push(
            menu::action("pencil", tr(copy, MessageId::NavigatorRenameOpen))
                .disabled(move || {
                    unavailable
                        || !captured.present(&available, &available_pane)
                        || if captured.row.item.as_file().is_some() {
                            !captured.file_rename_current(&available, &available_pane)
                        } else {
                            captured
                                .rename
                                .as_ref()
                                .is_none_or(|capture| !available.can_rename_session(capture))
                        }
                })
                .on_select(move || {
                    let Some(trigger) = trigger else {
                        return;
                    };
                    if let (Some(file), Some(scope)) =
                        (original.row.item.as_file(), &original.file_rename_scope)
                    {
                        let (target, state, pane) =
                            (original.clone(), action.clone(), action_pane.clone());
                        let guard = Rc::new(move || target.file_rename_current(&state, &pane));
                        let _ = action.begin_tab_file_rename(
                            scope.clone(),
                            file.clone(),
                            trigger,
                            guard,
                        );
                    } else if original.present(&action, &action_pane)
                        && let Some(capture) = &original.rename
                    {
                        action.rename_session(capture.clone(), trigger);
                    }
                })
                .into_element(),
        );
    }
    let capture = state.capture_tab_drag(target.row.item.clone());
    // Splitting is a desktop composition tool; compact navigation keeps one pane.
    let split_edges: Vec<_> = tab_edges()
        .into_iter()
        .filter(|_| !compact.get_untracked())
        .collect();
    if !split_edges.is_empty() {
        items.push(menu::separator().into_element());
    }
    for (edge, caption) in split_edges {
        let origin = state.clone();
        let pane = pane.clone();
        let target = target.clone();
        let capture = capture.clone();
        let available = {
            let origin = origin.clone();
            let pane = pane.clone();
            let target = target.clone();
            let capture = capture.clone();
            move || {
                target.present(&origin, &pane)
                    && capture.as_ref().is_some_and(|capture| {
                        origin.drag_fresh(capture) && capture.can_drop(capture.source, edge)
                    })
            }
        };
        items.push(
            menu::action(split_icon(edge), tr(copy, caption))
                .disabled(move || !available())
                .on_select(move || {
                    if target.present(&origin, &pane)
                        && let Some(capture) = &capture
                    {
                        origin.drop_tab_at(capture, capture.source, edge);
                    }
                })
                .into_element(),
        );
    }
    if let Some(id) = octarium_ui_terminal::kernel::TerminalTabs::request(&target.row.item)
        && let Some(projection) = feature_states()
            .terminal()
            .mounts()
            .projections()
            .with_untracked(|p| p.get(&id).cloned())
    {
        for (icon, caption, enabled, action) in [
            (
                "square-terminal",
                MessageId::TerminalStartAction,
                projection.actions.can_launch,
                projection.actions.launch.clone(),
            ),
            (
                "import",
                MessageId::TerminalAttachAction,
                projection.actions.can_attach,
                projection.actions.attach.clone(),
            ),
        ] {
            let origin = state.clone();
            let pane = pane.clone();
            let target = target.clone();
            let disabled_origin = origin.clone();
            let disabled_pane = pane.clone();
            let disabled_target = target.clone();
            let popup = popup.clone();
            items.push(
                menu::action(icon, tr(copy, caption))
                    .disabled(move || {
                        !enabled.get() || !disabled_target.present(&disabled_origin, &disabled_pane)
                    })
                    .on_select(move || {
                        if enabled.get()
                            && target.present(&origin, &pane)
                            && let Some(next) = pane.plan_navigation(
                                octarium_ui_terminal::kernel::TerminalTabs::item(id, None),
                            )
                        {
                            pane.publish_navigation(next);
                            if let Some(exit) = popup.exit()
                                && let Some(resource) = target.resource.clone()
                            {
                                origin.request_terminal_focus_after_popup(id, resource, exit);
                            }
                            action();
                        }
                    })
                    .into_element(),
            );
        }
    }
    items
}
