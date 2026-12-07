//! Window policy for built-in Dock tabs. The Shell owns dispatch and defaults.
mod close;
pub(super) mod drag;
pub(crate) mod pane;
pub(crate) mod persistence;
mod restore;

use std::{any::Any, cell::RefCell, rc::Rc};

use nsh_core::prelude::ReadSignal;
use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    window::{
        close::{CloseKind, ClosePromptItem},
        tab::{Tab, TabKind},
    },
};

use self::close::registered::{CloseBehavior, FILE_CLOSE, SESSION_CLOSE, TERMINAL_CLOSE};
use super::{
    ViewState,
    drag::{Activation, Capture},
    pane::{item::PaneItem, projection::Pane},
};
pub(crate) use drag::{PollResult, Preparation};
pub(in crate::nsh) use octarium_ui_browser::tab::KIND as BROWSER_KIND;

fn close_browser(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    if let Some(id) = item.as_browser() {
        state.browser_window().urls.update(|urls| {
            urls.remove(&(workspace.clone(), id.clone()));
        });
    }
}

pub(crate) type TabCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;
type Select = fn(&ViewState, &PaneItem);
type Primary = fn(&ViewState, Option<&WorkspaceKey>) -> Option<PaneItem>;
type Logical = fn(&ViewState, &PaneItem) -> bool;
type RestoreHost = fn(&ViewState, &PaneItem, &WorkspaceKey);
type LocalClose = fn(&ViewState, &PaneItem, &WorkspaceKey);
type Prepare = fn(&ViewState, &Capture, LeafId, Option<Edge>, Option<usize>) -> Preparation;
type Poll = fn(&ViewState, &dyn Any, &Capture) -> PollResult;
type DragIdentity = fn(
    &ViewState,
    &super::model::Model,
    &PaneItem,
    &WorkspaceKey,
) -> Option<super::pane::placement::ResourceIdentity>;

struct DragBehavior {
    prepare: Prepare,
    poll: Poll,
}

struct TabBehavior {
    tab: &'static dyn TabKind,
    codec: persistence::Codec,
    select: Option<Select>,
    primary: Option<Primary>,
    restore_selection: Option<Logical>,
    restore_host: Option<RestoreHost>,
    pre_close: Option<Logical>,
    local_close: Option<LocalClose>,
    drag_identity: Option<DragIdentity>,
    drag: Option<DragBehavior>,
    after_drop: Option<Select>,
    close: Option<CloseBehavior>,
}

impl TabBehavior {
    const fn new(tab: &'static dyn TabKind, codec: persistence::Codec) -> Self {
        Self {
            tab,
            codec,
            select: None,
            primary: None,
            restore_selection: None,
            restore_host: None,
            pre_close: None,
            local_close: None,
            drag_identity: None,
            drag: None,
            after_drop: None,
            close: None,
        }
    }
}

// Declaration order also determines the session, terminal, file order in close summaries.
const BUILT_INS: &[TabBehavior] = &[
    TabBehavior {
        select: Some(select_session),
        primary: Some(primary_session),
        restore_selection: Some(restore::session_selection),
        restore_host: Some(restore::session_host),
        drag_identity: Some(drag::session_identity),
        close: Some(SESSION_CLOSE),
        ..TabBehavior::new(&octarium_ui_sessions::tab::KIND, persistence::SESSION)
    },
    TabBehavior {
        select: Some(select_terminal),
        restore_host: Some(restore::terminal_host),
        after_drop: Some(drag::activate_terminal),
        close: Some(TERMINAL_CLOSE),
        ..TabBehavior::new(&octarium_ui_terminal::view::KIND, persistence::TERMINAL)
    },
    TabBehavior {
        select: Some(select_file),
        restore_host: Some(restore::file_host),
        pre_close: Some(close::unopened_file),
        drag_identity: Some(drag::file_identity),
        drag: Some(DragBehavior {
            prepare: drag::file_prepare,
            poll: drag::file_poll,
        }),
        close: Some(FILE_CLOSE),
        ..TabBehavior::new(&octarium_ui_files::view::files::KIND, persistence::FILE)
    },
    TabBehavior {
        local_close: Some(close_browser),
        ..TabBehavior::new(&BROWSER_KIND, persistence::BROWSER)
    },
    TabBehavior::new(&octarium_ui_git::view::git::tab::KIND, persistence::GIT),
];

fn behavior(kind: &str) -> Option<&'static TabBehavior> {
    BUILT_INS.iter().find(|entry| entry.tab.id() == kind)
}

pub(crate) fn tab<'a>(
    kind: &str,
    identity: &'a dyn Any,
    host: Option<Box<dyn Any>>,
) -> Option<Box<dyn Tab + 'a>> {
    behavior(kind)?.tab.tab(identity, host)
}

pub(crate) fn persisted(kind: &str) -> bool {
    behavior(kind).is_none_or(|entry| entry.tab.persisted())
}

pub(crate) fn requires_backend(kind: &str) -> bool {
    behavior(kind).is_none_or(|entry| entry.tab.requires_backend())
}

pub(crate) fn native_body(kind: &str) -> Option<&'static str> {
    behavior(kind)?.tab.native_body()
}

pub(crate) fn merge_key(kind: &str, identity: &dyn Any) -> Option<String> {
    behavior(kind)?.tab.merge_key(identity)
}

fn select_session(state: &ViewState, item: &PaneItem) {
    let Some(key) = item.as_session().cloned() else {
        return;
    };
    if !state.select_unobserved_session_tab(&key) {
        state.select_session(key);
    }
}

fn select_file(state: &ViewState, item: &PaneItem) {
    let Some(file) = item.as_file().cloned() else {
        return;
    };
    state.select_file(file);
}

fn select_terminal(state: &ViewState, item: &PaneItem) {
    let Some(request) = item.as_terminal() else {
        return;
    };
    let pane = Pane::new(state);
    if let Some(next) = pane.plan_navigation(item.clone()) {
        pane.publish_navigation(next);
        pane.launch_idle_terminal(request);
        state.request_terminal_focus(request);
    }
}

fn primary_session(state: &ViewState, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
    let key = state.selected.get()?;
    if workspace.is_some_and(|workspace| &key.workspace != workspace) {
        return None;
    }
    Some(PaneItem::session(key))
}

pub(crate) fn selection(kind: &str) -> Option<Select> {
    behavior(kind)?.select
}

pub(crate) fn primary(state: &ViewState, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
    BUILT_INS
        .iter()
        .filter_map(|entry| entry.primary)
        .find_map(|primary| primary(state, workspace))
}

pub(crate) fn is_primary(kind: &str) -> bool {
    behavior(kind).is_some_and(|entry| entry.primary.is_some())
}

pub(crate) fn restore_selection(state: &ViewState, item: &PaneItem) -> bool {
    behavior(item.kind())
        .and_then(|entry| entry.restore_selection)
        .is_some_and(|restore| restore(state, item))
}

pub(crate) fn restore_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    if let Some(restore) = behavior(item.kind()).and_then(|entry| entry.restore_host) {
        restore(state, item, workspace);
    }
}

pub(crate) fn pre_close(state: &ViewState, item: &PaneItem) -> bool {
    behavior(item.kind())
        .and_then(|entry| entry.pre_close)
        .is_some_and(|close| close(state, item))
}

pub(crate) fn prepare(
    state: &ViewState,
    capture: &Capture,
    target: LeafId,
    edge: Option<Edge>,
    index: Option<usize>,
) -> Preparation {
    capture
        .item
        .as_ref()
        .and_then(|item| behavior(item.kind()))
        .and_then(|entry| entry.drag.as_ref())
        .map_or(Preparation::Ready, |drag| {
            (drag.prepare)(state, capture, target, edge, index)
        })
}

pub(crate) fn poll(state: &ViewState, activation: &Activation) -> PollResult {
    behavior(activation.kind)
        .and_then(|entry| entry.drag.as_ref())
        .map_or(PollResult::Ready, |drag| {
            (drag.poll)(state, activation.pending.as_ref(), &activation.capture)
        })
}

pub(crate) fn after_drop(state: &ViewState, item: &PaneItem) {
    if let Some(activate) = behavior(item.kind()).and_then(|entry| entry.after_drop) {
        activate(state, item);
    }
}

pub(crate) fn closer(kind: &str) -> Option<&'static CloseBehavior> {
    behavior(kind)?.close.as_ref()
}

pub(crate) fn settle_local_close(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    if let Some(close) = behavior(item.kind()).and_then(|entry| entry.local_close) {
        close(state, item, workspace);
    }
}

pub(crate) fn close_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    closer(item.kind()).map_or(CloseKind::Direct, |close| (close.requirement)(state, item))
}

pub(crate) fn close_rows(state: &ViewState, pane: Option<&[PaneItem]>) -> Vec<ClosePromptItem> {
    BUILT_INS
        .iter()
        .filter_map(|entry| entry.close.as_ref())
        .filter_map(|close| (close.summary)(state, pane))
        .collect()
}

pub(super) fn window_close_rows(state: &ViewState) -> Vec<ClosePromptItem> {
    let mut rows = close_rows(state, None);
    rows.extend(
        octarium_ui_sessions::first_prompt::workspace::close_summary(
            state.first_send_pending(),
            || {
                state
                    .sessions_window()
                    .workspace_creation
                    .with_untracked(Option::is_some)
            },
        ),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_close_kinds_follow_confirmation_row_order() {
        let close_kinds: Vec<_> = BUILT_INS
            .iter()
            .filter(|entry| entry.close.is_some())
            .map(|entry| entry.tab.id())
            .collect();
        assert_eq!(close_kinds, ["session", "terminal", "file"]);
    }

    #[test]
    fn git_and_unknown_kinds_keep_their_window_policy() {
        assert!(persisted("git"));
        assert!(!requires_backend("git"));
        assert!(closer("git").is_none());
        assert!(persisted("unknown"));
        assert!(requires_backend("unknown"));
        assert!(selection("unknown").is_none());
        assert!(closer("unknown").is_none());
    }
}
