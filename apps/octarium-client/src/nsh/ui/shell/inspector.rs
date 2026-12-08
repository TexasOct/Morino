//! Binds workspace navigation to the retained drawer.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{I18n, message::MessageId};
use octarium_ui_window::drawer::{Drawer, OptionItem, Slide};

use octarium_ui_files::view::files::FILES_DRAWER;
use octarium_ui_sessions::subagents::view::SUBAGENTS_DRAWER;

use crate::nsh::{
    ui::shell::layout::{AuxiliaryPage, Layout},
    window::ViewState,
};

#[cfg(test)]
pub(crate) fn inspector(
    state: ViewState,
    layout: Layout,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
) -> View {
    let open = layout.inspector_open();
    let slide = Slide::new(layout.inspector_page(), open);
    inspector_frame(state, layout, open, computed(|| false), slide, copy)
}

pub(crate) fn inspector_frame(
    state: ViewState,
    layout: Layout,
    open: Memo<bool>,
    blocked: Memo<bool>,
    slide: Slide,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
) -> View {
    let option = |page, icon, title, shown| {
        let layout = layout.clone();
        let state = state.clone();
        OptionItem {
            icon,
            title,
            shown,
            select: Rc::new(move || {
                if !blocked.get_untracked() {
                    layout.show_auxiliary(&state, page);
                }
            }),
        }
    };
    let close_layout = layout.clone();
    let close_state = state.clone();
    let handle = layout.drawer_handle_guarded(
        octarium_ui_window::drawer::resize::DrawerSide::Right,
        state.clone(),
        blocked,
        copy,
    );
    Drawer {
        open,
        overlay: layout.inspector_overlay,
        full: layout.compact,
        width: layout.inspector_width,
        // Opening the menu doesn’t replace the editor. The page selection
        // callback above still goes through the live navigation guard.
        blocked,
        slide,
        segments: vec![
            option(
                AuxiliaryPage::Files,
                FILES_DRAWER.icon,
                FILES_DRAWER.title,
                layout.files_visible,
            ),
            option(
                AuxiliaryPage::Subagents,
                SUBAGENTS_DRAWER.icon,
                SUBAGENTS_DRAWER.title,
                layout.subagents_visible,
            ),
            option(
                AuxiliaryPage::Git,
                "git-branch",
                MessageId::ShellInspectorGit,
                layout.git_visible,
            ),
        ],
        on_close: Some(Rc::new(move || {
            close_layout.dismiss_inspector(&close_state);
        })),
        copy,
    }
    .view(handle)
}

#[cfg(test)]
mod tests;
