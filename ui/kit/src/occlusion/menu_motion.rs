//! Popup motion shares NSH's presence lifecycle and Reduced Motion handling.
use nsh_base::{
    ContextMenuElement, ContextMenuEvents, MenuElement, MenuEvent, PopoverElement, PopoverEvent,
    SelectElement,
};
use nsh_core::{element::StyleRefinement, prelude::*};

use crate::design::{dimension, motion::POPUP_TRAVEL, space};

const ENTER: &str = "transition duration-150 ease-out";
const START: &str = "transition-none";
const EXIT: &str = "duration-100 ease-in";

/// Move from/toward the anchor, not toward the edge where the popup landed.
fn offset(side: Option<Placement>) -> (f32, f32) {
    match side {
        Some(Placement::Top) => (0.0, POPUP_TRAVEL),
        Some(Placement::Bottom) => (0.0, -POPUP_TRAVEL),
        Some(Placement::Left) => (POPUP_TRAVEL, 0.0),
        Some(Placement::Right) => (-POPUP_TRAVEL, 0.0),
        None => (0.0, 0.0),
    }
}

// NSH reports the resolved side after layout. Before that, the starting
// frame is transparent and has no offset; never guess from requested placement.
fn hidden(s: StyleRefinement, side: Signal<Option<Placement>>) -> StyleRefinement {
    s.opacity(0.0)
        .translate_x(move || px(offset(side.get()).0))
        .translate_y(move || px(offset(side.get()).1))
}

pub(super) fn menu(position: impl Fn(&MenuEvent) + 'static) -> MenuElement {
    let side = signal(None);
    nsh_base::menu()
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_class(ENTER)
        .popup_macos(crate::style::macos_popup_backdrop)
        .popup_starting_class(START)
        .popup_starting_style(move |s| hidden(s, side))
        .popup_ending_class(EXIT)
        .popup_ending_style(move |s| hidden(s, side))
        .on_position(move |event: &MenuEvent| {
            if let MenuEvent::Position(placement, ..) = event {
                side.set(Some(*placement));
            }
            position(event);
        })
        .child(reset_side_on_unmount(side))
}

pub fn context_menu(position: impl Fn(&ContextMenuEvents) + 'static) -> ContextMenuElement {
    let side = signal(None);
    nsh_base::context_menu()
        .offset(Points(2.0))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_class(ENTER)
        .popup_macos(crate::style::macos_popup_backdrop)
        .popup_starting_class(START)
        .popup_starting_style(move |s| hidden(s, side))
        .popup_ending_class(EXIT)
        .popup_ending_style(move |s| hidden(s, side))
        .on_position(move |event: &ContextMenuEvents| {
            if let ContextMenuEvents::Position(placement, ..) = event {
                side.set(Some(*placement));
            }
            position(event);
        })
        .child(reset_side_on_unmount(side))
}

/// Anchored popover with anchor-side 4pt travel + fade entrance/exit motion.
pub fn popover() -> PopoverElement {
    let side = signal(None);
    nsh_base::popover()
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_class(ENTER)
        .popup_macos(crate::style::macos_popup_backdrop)
        .popup_starting_class(START)
        .popup_starting_style(move |s| hidden(s, side))
        .popup_ending_class(EXIT)
        .popup_ending_style(move |s| hidden(s, side))
        .on_position(move |event: &PopoverEvent| {
            if let PopoverEvent::Position(placement, ..) = event {
                side.set(Some(*placement));
            }
        })
        .child(reset_side_on_unmount(side))
}

// Select may cover its trigger instead of sitting beside it and does not
// expose the resolved side. In that case use a fade without translation.
pub(crate) fn animated_select() -> SelectElement {
    nsh_base::select()
        .popup_class("transition-opacity duration-150 ease-out")
        .popup_macos(crate::style::macos_popup_backdrop)
        .popup_starting_class("opacity-0 transition-none")
        .popup_ending_class("opacity-0 duration-100 ease-in")
}

fn reset_side_on_unmount(side: Signal<Option<Placement>>) -> impl IntoElement {
    when(
        || true,
        move || {
            cleanup(move || {
                side.try_set(None);
            });
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_motion_starts_on_the_anchor_side_of_the_resolved_placement() {
        assert_eq!(offset(Some(Placement::Top)), (0.0, 4.0));
        assert_eq!(offset(Some(Placement::Bottom)), (0.0, -4.0));
        assert_eq!(offset(Some(Placement::Left)), (4.0, 0.0));
        assert_eq!(offset(Some(Placement::Right)), (-4.0, 0.0));
        assert_eq!(offset(None), (0.0, 0.0));
    }
}
