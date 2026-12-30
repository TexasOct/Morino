//! Composer state models, sequencing, picker search, and pending send custody types.

use std::{cell::Cell, rc::Rc, sync::Arc};

use morino_api::{ServiceId, WorkspaceKey, files::WorkspaceFileMatch};
use morino_domain::settings::locale::SupportedLocale;
use morino_plugin_sdk::i18n::message::UiText;
use nsh_core::prelude::*;

use super::super::completion::FileSearchView;
use crate::{controller::SendIntent, reading::row::SessionRow};

/// The facts the composer reads from the frame's projection, and the one
/// place it reports a refusal. The plugin supplies this value; no client
/// model trait is involved.
#[derive(Clone, Default, PartialEq)]
pub struct ComposerModel {
    pub request: u64,
    pub connected: bool,
    pub workspace: Option<WorkspaceKey>,
    pub service: Option<ServiceId>,
    pub sessions: Vec<SessionRow>,
    pub permission_submission: u64,
    pub error: Option<String>,
}

impl ComposerModel {
    /// The current connection request fence.
    pub fn request(&self) -> u64 {
        self.request
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    /// The workspace whose observation the model currently describes.
    pub fn workspace(&self) -> Option<&WorkspaceKey> {
        self.workspace.as_ref()
    }

    pub fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }

    pub fn sessions(&self) -> &[SessionRow] {
        &self.sessions
    }

    /// The worker's permission-response processing watermark.
    pub fn permission_submission(&self) -> u64 {
        self.permission_submission
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

/// One allocator per shared SessionPort. Pane-local composers must not reuse
/// submission IDs against that worker's scalar processing watermarks.
#[derive(Clone, Default)]
pub struct ComposerSequencer(Rc<Cell<u64>>);

impl ComposerSequencer {
    pub(super) fn next_after(&self, floor: u64) -> Option<u64> {
        let next = self.0.get().max(floor).checked_add(1)?;
        self.0.set(next);
        Some(next)
    }
}

/// What the Model picker's search field holds. It lives on the composer
/// because the popup re-renders with the composer: a field that owned its own
/// signal would be rebuilt empty on the next render and lose the typed text.
#[derive(Clone, Copy)]
pub struct PickerSearch {
    query: Signal<String>,
    focused: Signal<bool>,
    composing: Signal<bool>,
}

impl Default for PickerSearch {
    fn default() -> Self {
        Self::new()
    }
}

impl PickerSearch {
    pub fn new() -> Self {
        Self {
            query: signal(String::new()),
            focused: signal(false),
            composing: signal(false),
        }
    }

    pub fn query(&self) -> Signal<String> {
        self.query
    }

    pub fn focused(&self) -> Signal<bool> {
        self.focused
    }

    pub fn composing(&self) -> Signal<bool> {
        self.composing
    }

    /// Forget the text and the focus the closing popup held.
    pub fn clear(&self) {
        self.query.set(String::new());
        self.composing.set(false);
        self.focused.set(false);
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct FileSearchState {
    pub(super) request: u64,
    pub(super) workspace: Option<WorkspaceKey>,
    pub(super) view: FileSearchView,
}

pub(super) fn file_search_state_from_result(
    request: u64,
    workspace: WorkspaceKey,
    query: String,
    result: Result<Vec<WorkspaceFileMatch>, String>,
) -> FileSearchState {
    match result {
        Ok(matches) => FileSearchState {
            request,
            workspace: Some(workspace),
            view: FileSearchView {
                query: Some(query),
                matches: Arc::new(matches),
                error: None,
            },
        },
        Err(error) => FileSearchState {
            request,
            workspace: Some(workspace),
            view: FileSearchView {
                query: Some(query),
                matches: Default::default(),
                error: Some(error),
            },
        },
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct PendingSend {
    pub(super) request: u64,
    pub(super) intent: SendIntent,
    pub(super) defer_until_idle: bool,
}


thread_local! {
    static FALLBACK_COPY: std::cell::RefCell<Option<morino_plugin_sdk::i18n::I18n>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn fallback_render(text: &UiText) -> String {
    FALLBACK_COPY.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| morino_plugin_sdk::i18n::I18n::new(SupportedLocale::default()))
            .render(text)
    })
}
