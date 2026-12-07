//! Standalone pre-workspace draft page. It edits the full local payload through
//! the one window-owned `LocalWindow`; it creates no workspace, session,
//! controller, terminal or send authority merely by being visible.
use std::{cell::RefCell, rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_api::{
    BackendId, ServiceId,
    snapshots::ProjectAgentSettings,
    workspace::drafts::{
        WorkspaceDraftAttachment, WorkspaceDraftContent, WorkspaceDraftModel,
        WorkspaceDraftPayload, WorkspaceDraftProjectSelection, WorkspaceDraftSettings,
        WorkspaceDraftTarget,
    },
};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_sessions::composer::{
    local_draft::LocalDraftEditor,
    view::{
        ComposerOptions, ComposerPickerKind, ComposerPickerOption, ComposerPickerSearch,
        DraftAttachment, DraftComposerPanel, composer_column, composer_pill_picker,
        draft_panel_with_ref, settings_picker,
    },
};
use octarium_ui_theme::style::{self, ModernStyled, space, typography};

use crate::nsh::window::{DraftSettingsReceipt, DraftSettingsResult, ViewState, model::ProjectRow};

type Copy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

mod choices;
mod discovery;
mod document;
mod first_send;
mod page;
mod pickers;
mod target;
mod worktree;

use choices::*;
use document::*;
pub(crate) use page::page;
use target::*;

#[derive(Clone)]
enum Discovery {
    Idle,
    Loading,
    Ready(Rc<ProjectAgentSettings>),
    Unavailable(String),
}

fn tr(copy: Copy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

#[cfg(test)]
mod tests;

pub(in crate::nsh) fn draft_visible(state: &ViewState, settings_open: Signal<bool>) -> Memo<bool> {
    let state = state.clone();
    computed(move || {
        !settings_open.get()
            && (state.page.get() == crate::nsh::window::Page::LocalDraft || state.first_send_held())
    })
}

#[cfg(test)]
pub(in crate::nsh) fn draft_area(state: &ViewState, settings_open: Signal<bool>) -> View {
    let visible = draft_visible(state, settings_open);
    octarium_ui_window::window::retained_page(move || !visible.get())
}
