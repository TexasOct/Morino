//! Retained pane headers. Session destinations follow model order.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_theme::style::{self, ColorRole, StatusLight, dimension, shape, space};
use octarium_ui_window::{dock::tiling::Edge, menu, window::tab::activity::Outcome};

use crate::nsh::{
    ui::shell::layout::Layout,
    window::{
        ViewState,
        model::Model,
        pane::{item::PaneItem, projection::Pane},
        tab_activity::Indicator,
    },
};

#[derive(Clone, PartialEq)]
struct Identity {
    key: SessionKey,
    request: u64,
    service: Option<ServiceId>,
    incarnation: Option<u64>,
}
impl Identity {
    fn capture(item: &PaneItem, model: &Model) -> Option<Self> {
        let key = item.as_session()?;
        let mut matches = model.sessions.iter().filter(|row| &row.key == key);
        let row = matches.next()?;
        matches.next().is_none().then(|| Self {
            key: key.clone(),
            request: model.request,
            service: model.service.clone(),
            incarnation: row.incarnation,
        })
    }

    fn present(&self, model: &Model) -> bool {
        model.connected
            && model.request == self.request
            && model.service == self.service
            && self
                .service
                .as_ref()
                .is_some_and(|service| service.backend == self.key.workspace.backend)
            && model.selected.as_ref() == Some(&self.key.workspace)
            && {
                let mut matches = model.sessions.iter().filter(|row| row.key == self.key);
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
    item: PaneItem,
    scope: MenuScope,
    title: String,
    close_title: String,
    accessibility: String,
    dirty: bool,
    identity: Option<Identity>,
    indicator: Indicator,
}

#[cfg(test)]
pub(in crate::nsh) fn session_tab_presentation(
    state: &ViewState,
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
    state.model.with_untracked(|model| {
        let saved = state
            .sessions_window()
            .saved_session_tab_labels
            .get_untracked();
        use octarium_ui_window::window::tab::Tab;
        let cached = saved
            .as_ref()
            .filter(|(workspace, _)| workspace == &key.workspace)
            .and_then(|(_, labels)| labels.get(&key.session.0));
        let row = model.sessions.iter().find(|row| &row.key == key);
        let tab = octarium_ui_sessions::tab::SessionTab {
            facts: model.session_tab_facts(key, cached),
            state: row.map(|row| row.state.clone()),
            status: None,
            copy: Some(copy.read_only()),
        };
        (tab.title(), tab.agent(), row.is_some())
    })
}

pub(crate) fn tabs(
    state: ViewState,
    layout: Layout,
    pane: Pane,
    interactive: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let model = state.model;
    let items = pane.items();
    let selected = pane.selected();
    let pane_active = state.is_active();
    let connection = state.connection.clone();
    let terminal_projection = state.terminal_window().mounts.projections();
    let activity = state.clone();
    let file_label = octarium_ui_files::view::editor::editor_tab_label(Rc::new(move || {
        let workspace = model.with_untracked(|model| model.selected.clone())?;
        connection
            .as_ref()?
            .feature::<crate::nsh::window::FilesHandle>()?
            .editor(&workspace)
    }));
    let rows = computed(move || {
        let saved = activity.sessions_window().saved_session_tab_labels.get();
        items.with(|items| {
            model.with(|model| {
                let label = file_label.get();
                let cx = dispatch::Context {
                    state: &activity,
                    copy,
                    model,
                    file_label: label.as_ref(),
                    saved_session_labels: saved.as_ref(),
                    terminals: terminal_projection,
                };
                items
                    .iter()
                    .map(|item| {
                        let (title, close_title, accessibility, dirty) =
                            dispatch::tab(item, &cx, None)
                                .map(|tab| {
                                    (
                                        tab.title(),
                                        tab.close_title(),
                                        tab.accessibility(),
                                        tab.dirty(),
                                    )
                                })
                                .unwrap_or_default();
                        let indicator = model
                            .selected
                            .as_ref()
                            .map_or(Indicator::default(), |workspace| {
                                activity.tab_indicator(workspace, item)
                            });
                        TabRow {
                            item: item.clone(),
                            scope: MenuScope::capture(model),
                            title,
                            close_title,
                            accessibility,
                            dirty,
                            identity: Identity::capture(item, model),
                            indicator,
                        }
                    })
                    .collect::<Vec<_>>()
            })
        })
    });
    let create = state.clone();
    let create_pane = pane.clone();
    let options_state = state.clone();
    let options = pane.clone();
    let options_popup = octarium_ui_theme::occlusion::Popup::new();
    let options_capture = options_popup.clone();

    view()
        .flex_row()
        .items_center()
        .h(px(dimension::PANE_HEADER))
        .flex_shrink_0()
        .min_w(px(0.0))
        // Header inset follows its top breathing room, not the document gutter.
        .px(px(dimension::TAB_INSET_Y))
        .gap(px(dimension::TABS_GAP))
        .child(
            octarium_ui_theme::style::quiet_scroll()
                .horizontal()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(dimension::TABS_GAP))
                        .child(each(
                            move || rows.get(),
                            |row| row.item.clone(),
                            move |row, _| {
                                let guard = state.clone();
                                let unavailable = computed(move || {
                                    row.with(|row| {
                                        !model.with(|model| row.scope.present(model))
                                            || row.identity.as_ref().is_some_and(|identity| {
                                                !model.with(|model| identity.present(model))
                                            })
                                    })
                                });
                                let disabled = computed(move || !interactive.get() || unavailable.get() || guard.navigation_blocked());
                                let select = pane.clone();
                                let close = pane.clone();
                                let close_disabled = computed(move || {
                                    disabled.get() || row.with(|row| row.item.as_session().is_some() && row.identity.is_none())
                                });
                                let tab_ref = element_ref();
                                state.dock_drag.register_tab(
                                    state.leaf_id(),
                                    row.get_untracked().item,
                                    tab_ref,
                                );
                                effect(move || {
                                    if selected.get().as_ref() == Some(&row.get().item) {
                                        tab_ref.reveal(
                                            nsh_core::RevealOptions::default().animated(false),
                                        );
                                    }
                                });
                                // Sibling buttons: close is never nested inside the tab target.
                                // The close overlays the label instead of reserving space; a
                                // gradient fade keeps the truncated text readable underneath.
                                let hovered = signal(false);
                                view()
                                    .element_ref(&tab_ref)
                                    .relative()
                                    .group()
                                    .flex_row()
                                    .items_center()
                                    .flex_shrink_0()
                                    .max_w(px(dimension::TAB_MAX))
                                    .rounded(px(shape::TAB))
                                    .border(px(dimension::BORDER))
                                    .border_color(nsh_core::element::AdaptiveColor::TRANSPARENT)
                                    .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                                    .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                                    .style_when(
                                        move || selected.get().as_ref() == Some(&row.get().item),
                                        |s| {
                                            s.bg(move || style::neutral(if pane_active.get() { style::surface::ACTIVE_TAB } else { style::surface::TAB_INACTIVE_FILL }))
                                                .border_color(move || style::neutral(if pane_active.get() { style::surface::TAB_EDGE } else { style::surface::TAB_INACTIVE_EDGE }))
                                        },
                                    )
                                    .style_when(
                                        move || {
                                            hovered.get()
                                                && selected.get().as_ref() != Some(&row.get().item)
                                        },
                                        |s| s.bg(style::hover_surface()),
                                    )
                                    .child(commands::context(
                                        state.clone(),
                                        pane.clone(),
                                        row,
                                        layout.compact,
                                        (tab_ref, interactive),
                                        crate::nsh::window::drag::tab(
                                            state.clone(),
                                            interactive,
                                            move || row.get_untracked().item,
                                            style::tab()
                                                .disabled_style(|s| s.opacity(move || style::availability_opacity(unavailable.get(), 1.0)))
                                                .flex_shrink(1.0)
                                                .selected_style(|s| s.bg(nsh_core::element::AdaptiveColor::TRANSPARENT).text_color(move || style::color(if pane_active.get() { ColorRole::TabActive } else { ColorRole::TabInactive })))
                                                .selected(move || {
                                                    selected.get().as_ref() == Some(&row.get().item)
                                                })
                                                .disabled(move || disabled.get())
                                                .accessibility_label(move || {
                                                    Some(tab_label(copy, &row.get()).into())
                                                })
                                                .on_press(move || {
                                                    if !disabled.get_untracked() {
                                                        select.select(row.get_untracked().item);
                                                    }
                                                })
                                                .child({
                                                    let status = computed(move || row.with(|r| r.indicator.status));
                                                    dynamic({
                                                        let model = state.model;
                                                        let terminals =
                                                            state.terminal_window().mounts.projections();
                                                        let saved = state
                                                            .sessions_window()
                                                            .saved_session_tab_labels;
                                                        let view = state.clone();
                                                        move || {
                                                            let item = row.with(|row| row.item.clone());
                                                            model.with(|m| {
                                                                let label = file_label.get();
                                                                let saved = saved.get();
                                                                dispatch::decoration(
                                                                    &item,
                                                                    &dispatch::Context {
                                                                        state: &view,
                                                                        copy,
                                                                        model: m,
                                                                        file_label: label.as_ref(),
                                                                        saved_session_labels: saved.as_ref(),
                                                                        terminals,
                                                                    },
                                                                    status,
                                                                )
                                                            })
                                                        }
                                                    })
                                                })
                                                .child(when(
                                                    move || row.get().dirty,
                                                    || {
                                                        view()
                                                            .flex_none()
                                                            .w(px(dimension::TAB_STATUS_DOT))
                                                            .h(px(dimension::TAB_STATUS_DOT))
                                                            .rounded_full()
                                                            .bg(style::color(ColorRole::Quiet))
                                                            .accessibility_elements_hidden(true)
                                                    },
                                                ))
                                                .child(
                                                    text(move || row.get().title)
                                                        .min_w(px(0.0))
                                                        .flex_shrink(1.0)
                                                        .truncate(),
                                                ),
                                        ),
                                        copy,
                                    ))
                                    .child(
                                        view()
                                            .absolute()
                                            .right(px(0.0))
                                            .top(px(0.0))
                                            .bottom(px(0.0))
                                            .w(px(
                                                dimension::TAB_CLOSE_TARGET
                                                    + space::LG
                                                    + dimension::TAB_CLOSE_INSET,
                                            ))
                                            .flex_row()
                                            .items_center()
                                            .pl(px(space::LG))
                                            .pr(px(dimension::TAB_CLOSE_INSET))
                                            .rounded_r(px(shape::TAB))
                                            .bg_linear_to_r()
                                            // Fade the tab's own surface to zero alpha rather
                                            // than an unrelated transparent stop, so the veil
                                            // never shifts the tab's tone.
                                            .gradient_from(move || {
                                                style::color(
                                                    if selected.get().as_ref()
                                                        == Some(&row.get().item)
                                                    {
                                                        ColorRole::Hover
                                                    } else {
                                                        ColorRole::Pane
                                                    },
                                                )
                                                .opacity(0.0)
                                            })
                                            // Reach full opacity before the X starts:
                                            // the close must never sit on legible text.
                                            .gradient_to_position(percentage(0.30))
                                            .gradient_to(move || {
                                                style::color(
                                                    if selected.get().as_ref()
                                                        == Some(&row.get().item)
                                                    {
                                                        ColorRole::Hover
                                                    } else {
                                                        ColorRole::Pane
                                                    },
                                                )
                                            })
                                            .opacity(move || {
                                                let compact_selected = layout.compact.get()
                                                    && selected.get().as_ref()
                                                        == Some(&row.get().item);
                                                if hovered.get() || compact_selected {
                                                    1.0_f32
                                                } else {
                                                    0.0_f32
                                                }
                                            })
                                            .group_focus_within(|s| s.opacity(1.0_f32))
                                            .pointer_events(move || {
                                                let compact_selected = layout.compact.get()
                                                    && selected.get().as_ref()
                                                        == Some(&row.get().item);
                                                if hovered.get() || compact_selected {
                                                    PointerEvents::Auto
                                                } else {
                                                    PointerEvents::None
                                                }
                                            })
                                            .child({
                                                    let close = close.clone();
                                                    style::tab_close()
                                                        .disabled_style(|s| s.opacity(move || style::availability_opacity(close_disabled.get(), octarium_ui_theme::design::state::TAB_CLOSE_OPACITY)))
                                                        .disabled(move || close_disabled.get())
                                                        .accessibility_label(move || {
                                                            let row = row.get();
                                                            Some(
                                                                copy.with(|i18n| {
                                                                    i18n.borrow_mut().tr(
                                                                        MessageId::WorkspaceCloseTabNamed,
                                                                        &[(
                                                                            "title",
                                                                            UiValue::Text(row.close_title),
                                                                        )],
                                                                    )
                                                                })
                                                                .into(),
                                                            )
                                                        })
                                                        .on_press(move || {
                                                            if !close_disabled.get_untracked() {
                                                                close.close(
                                                                    &row.get_untracked().item,
                                                                );
                                                            }
                                                        })
                                            }),
                                    )
                            },
                        )),
                ),
        )
        .child(menu::panel_menu(
            "plus",
            move || tr(copy, MessageId::ShellAddTab),
            {
                let state = create.clone();
                move || !interactive.get() || state.navigation_blocked()
            },
            move || model.with(|m| m.selected.is_none()),
            || false,
            move || add_menu(create.clone(), create_pane.clone(), copy),
        ))
        .child(menu::panel_menu_for_popup(
            "ellipsis",
            move || tr(copy, MessageId::WorkspacePanelOptions),
            {
                let state = options_state.clone();
                move || !interactive.get() || state.navigation_blocked()
            },
            || false,
            || false,
            move || {
                options_menu(
                    options_state.clone(),
                    options.clone(),
                    rows,
                    layout.compact,
                    copy,
                    options_capture.clone(),
                )
            },
            options_popup,
        ))
}

/// Capture a menu's original targets once per opening. Every command still
/// revalidates its transaction before dispatch.
fn options_menu(
    options_state: ViewState,
    options: Pane,
    rows: Memo<Vec<TabRow>>,
    compact: Memo<bool>,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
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
            menu::action("close", tr(copy, MessageId::ShellCloseCurrentTab))
                .disabled(true)
                .into_element(),
        ],
    }
}

/// Creation commands share the original pane actions and capture the workspace
/// at popup time. A delayed selection cannot target a newer workspace.
fn add_menu(
    state: ViewState,
    pane: Pane,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> Vec<AnyElement> {
    use octarium_api::terminal_agents::TerminalAgentKind as Kind;
    let model = state.model;
    let scope = model.with_untracked(MenuScope::capture);
    let session_scope = scope.clone();
    let create = state.clone();
    let terminal = pane.clone();
    let browser = pane.clone();
    let browser_scope = scope.clone();
    let mut menu = vec![
        menu::action("message-square", tr(copy, MessageId::ShellCreateSession))
            .disabled(state.creating_blocked().get_untracked())
            .on_select(move || {
                if model.with_untracked(|m| session_scope.present(m)) {
                    create.create_session();
                }
            })
            .into_element(),
        menu::action("terminal", tr(copy, MessageId::ShellOpenTerminal))
            .disabled(scope.workspace.is_none())
            .on_select(move || {
                if model.with_untracked(|m| scope.present(m)) {
                    terminal.open_terminal();
                }
            })
            .into_element(),
        menu::action("globe", tr(copy, MessageId::ShellOpenBrowser))
            .disabled(browser_scope.workspace.is_none())
            .on_select(move || {
                if model.with_untracked(|m| browser_scope.present(m)) {
                    browser.open_browser();
                }
            })
            .into_element(),
        menu::separator().into_element(),
        menu::action("bot", tr(copy, MessageId::ShellTerminalProfiles))
            .disabled(true)
            .into_element(),
    ];
    for &kind in Kind::ALL {
        let pane = pane.clone();
        let scope = model.with_untracked(MenuScope::capture);
        menu.push(
            menu::action_with_icon(
                octarium_ui_terminal::view::agent_icon(kind),
                octarium_ui_terminal::view::agent_product_name(kind),
            )
            .disabled(scope.workspace.is_none())
            .on_select(move || {
                if model.with_untracked(|m| scope.present(m)) {
                    pane.open_agent(kind);
                }
            })
            .into_element(),
        );
    }
    menu
}

fn split_icon(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => "panel-left",
        Edge::Right => "panel-right",
        Edge::Top => "arrow-up",
        Edge::Bottom => "panel-bottom",
    }
}

fn tab_edges() -> [(Edge, MessageId); 4] {
    [
        (Edge::Left, MessageId::WorkspaceSplitTabLeft),
        (Edge::Right, MessageId::WorkspaceSplitTabRight),
        (Edge::Top, MessageId::WorkspaceSplitTabTop),
        (Edge::Bottom, MessageId::WorkspaceSplitTabBottom),
    ]
}

fn tr(copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}
fn tab_label(copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>, row: &TabRow) -> String {
    let mut label = row.accessibility.clone();
    // Failure is announced; running is conveyed by the live light and the
    // conversation itself, so it does not stack onto every tab name.
    if row.indicator.status == StatusLight::Error {
        label.push_str(" · ");
        label.push_str(&tr(copy, MessageId::NavigatorStatusError));
    }
    if let Some(outcome) = row.indicator.unread {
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
mod dispatch;
#[cfg(test)]
mod tests;
