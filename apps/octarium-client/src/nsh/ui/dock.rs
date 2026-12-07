//! Dock presentation over window-owned topology, placement, pane and close values.
pub(crate) mod body;
mod card;
pub(super) use card::pane_card;
pub(crate) mod confirmation;
pub(super) mod content;
pub(crate) mod projection;
pub(crate) mod tabs;

pub(super) fn register_git_tile_opener(
    state: &crate::nsh::window::ViewState,
) -> octarium_ui_git::view::git::tiled::Open {
    use crate::nsh::window::pane::item::PaneItem;
    use octarium_ui_git::view::git::tab::GitPaneItem;

    let place = state.clone();
    let connected = state.connection.is_some();
    octarium_ui_git::view::git::tab::KIND.register_tile_opener(
        state.model.read_only(),
        |model| &model.git,
        move || connected,
        move |tab| {
            place.open_tab(PaneItem::git_tab(tab));
        },
    )
}
