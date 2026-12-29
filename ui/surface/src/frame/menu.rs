//! Shared `+` launch menu rows for workspace add triggers.

use std::{cell::RefCell, rc::Rc};

use morino_i18n::I18n;
use morino_ui_kit::{
    design::dimension,
    menu::{menu_item_with_leading, menu_separator},
    style::{self, ColorRole},
};
use nsh_core::prelude::*;

use crate::{
    frame::FrameState,
    plugin::{AddMenuIcon, HostCommand, PlacementHint, SurfaceSlot},
};

/// Build the shared menu rows for the top-strip `+` button and sidebar `+`
/// button (which open panels in a new stage).
pub fn add_menu_rows(
    state: &FrameState,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    blocked: Memo<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
) -> Vec<AnyElement> {
    add_menu_rows_with_placement(state, PlacementHint::NewStage, locale, blocked, sink)
}

/// Build the shared `+` menu rows using an explicit [`PlacementHint`]
/// (e.g. `Leaf(leaf)` for placeholder panes, `AppendToStage` for the window
/// top-right `+ Add` button, or `NewStage` for top tab-strip / sidebar `+`).
pub fn add_menu_rows_with_placement(
    state: &FrameState,
    placement: PlacementHint,
    locale: ReadSignal<Rc<RefCell<I18n>>>,
    blocked: Memo<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
) -> Vec<AnyElement> {
    let entries = state.add_menu_entries();
    let mut rows: Vec<AnyElement> = Vec::new();
    if !entries.is_empty() {
        let mut seen_sections = Vec::new();
        for (kind, entry) in entries {
            if entry.section.starts_group()
                && !seen_sections.contains(&entry.section)
                && !rows.is_empty()
            {
                rows.push(menu_separator().into_element());
            }
            if !seen_sections.contains(&entry.section) {
                seen_sections.push(entry.section);
            }
            let label = locale.with(|i| i.borrow_mut().render(&entry.label));
            let leading = match entry.icon {
                AddMenuIcon::Named(icon) => style::icon(icon)
                    .w(px(dimension::MENU_ICON))
                    .h(px(dimension::MENU_ICON))
                    .text_color(style::color(ColorRole::Quiet))
                    .into_element(),
                AddMenuIcon::Element(el) => *el,
            };
            let id = entry.id;
            let entry_disabled = entry.disabled;
            let item_sink = sink.clone();
            rows.push(
                menu_item_with_leading(leading, label)
                    .disabled_style(move |s| {
                        s.opacity(style::availability_opacity(entry_disabled, 1.0))
                    })
                    .disabled(move || entry_disabled || blocked.get())
                    .on_select(move || {
                        if !blocked.get_untracked() {
                            item_sink(HostCommand::InvokeAddMenu {
                                kind,
                                id: id.clone(),
                                placement,
                            });
                        }
                    })
                    .into_element(),
            );
        }
    } else {
        for (descriptor, resource) in state.tiling_launch_items() {
            let label_text = locale.with(|i| match descriptor.label {
                Some(id) => i.borrow_mut().tr_ref(id, &[]),
                None => descriptor.kind.to_owned(),
            });
            let icon = descriptor.icon.unwrap_or("plus");
            let item_sink = sink.clone();
            rows.push(
                menu_item_with_leading(
                    style::icon(icon)
                        .w(px(dimension::MENU_ICON))
                        .h(px(dimension::MENU_ICON))
                        .text_color(style::color(ColorRole::Quiet)),
                    label_text,
                )
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .on_select(move || {
                    if !blocked.get_untracked() {
                        item_sink(HostCommand::OpenPanel {
                            slot: SurfaceSlot::Tiling,
                            resource: resource.clone(),
                            placement,
                        });
                    }
                })
                .into_element(),
            );
        }
    }
    rows
}
