//! Retained terminal body and shell projections over one observation.
//! Mounting never launches a process; Connection supplies explicit custody.
//!
//! `protocol`, `paint`, `copy`, `presentation`, `links` and `mailbox` are public
//! because the client's retained AppKit grid renders and hit-tests from them.
//! They carry no platform API: the in-tree grid reads the same modules.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::prelude::*;

use crate::{
    controller::{TerminalController, TerminalScope},
    pty::PtyOpener,
};
#[cfg(test)]
mod agent;
mod body;
#[cfg(target_os = "macos")]
pub mod copy;
mod dock;
pub use dock::{Observation, TerminalDock, TerminalDockActions};
mod emulator;
pub mod links;
pub mod mailbox;
mod mounts;
mod nsh;
mod observation;
mod page;
#[cfg(target_os = "macos")]
pub mod paint;
pub mod presentation;
pub mod protocol;
mod retained;
mod tab;
pub use body::{
    TerminalActions, TerminalCloseDecision, TerminalClosePhase, TerminalInputFailure,
    TerminalInputRecovery, TerminalTabState, terminal_actions, terminal_agent, terminal_body,
    terminal_clean_exit, terminal_input_recovery, terminal_tab_state,
};
pub use mounts::WindowMounts;
pub(crate) use octarium_ui_theme::brand::agent_icon;
pub use page::{TerminalPageCopy, TerminalPageText, localize_terminal_page_text};
pub use retained::RetainedTerminalHost;
pub use tab::{
    ActivityScope, CloseSnapshot, ControllerSnapshot, KIND, KIND_ID, Kind, NATIVE_BODY, TabHost,
    TabProjection, TerminalTab, TerminalTabLabel, activity as tab_activity, agent_product_name,
    build_tab, close_kind, close_summary, observe_terminal_tab_agent, terminal_close_prompt,
    terminal_tab_label,
};
/// Host-owned notification delivery for lifecycle and non-actionable failures.
#[derive(Clone)]
pub struct TerminalFeedback(pub Rc<dyn Fn(String, octarium_ui_theme::design::FeedbackLevel)>);

/// Host-resolved opacity of the workspace material, including solid fallbacks.
#[derive(Clone, Copy)]
pub struct TerminalBackgroundOpacity(pub nsh_core::prelude::Memo<f32>);

/// A program's OSC 8 link opened a local file target.
pub const FILE_OPEN_EVENT: &str = "terminal-file-open";
/// A component-owned composition update forwarded by the retained native grid.
pub const COMPOSITION_EVENT: &str = "terminal-composition";
pub const COMPONENT: &str = "octarium/terminal-grid";
pub const FRAME_PROP: &str = "frame";
/// OSC 52 clipboard write from a program, applied once per serial.
pub const CLIPBOARD_PROP: &str = "clipboard";
pub const EVENT: &str = "terminal";

/// Whether the terminal grid draws in the NSH tree instead of a native view.
/// In-tree by default; `OCTARIUM_TERMINAL_GRID=native` keeps the AppKit grid
/// for comparison, and the native probes use it directly.
pub(crate) fn in_tree_grid() -> bool {
    std::env::var_os("OCTARIUM_TERMINAL_GRID").is_none_or(|value| value != "native")
}

/// Whether the local opt-in Termini bridge is active.
///
/// The native grid publishes the answer once its bridge resolves, so the in-tree
/// grid never claims a scrollback surface it cannot drive.
static TERMINI: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
pub(crate) fn termini_enabled() -> bool {
    TERMINI.get().copied().unwrap_or(false)
}

/// Reports whether the native grid's Termini bridge loaded. First answer wins.
#[cfg(target_os = "macos")]
pub fn publish_termini(enabled: bool) {
    let _ = TERMINI.set(enabled);
}
/// The already resolved font; this leaf never edits preferences.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TerminalFont {
    pub family: Option<String>,
    pub size: Option<f64>,
    pub line_height_scale: octarium_domain::settings::fonts::TerminalLineHeight,
}

impl TerminalFont {
    fn effective_size(&self) -> f64 {
        let default = f64::from(octarium_ui_theme::design::typography::CODE.size);
        octarium_domain::settings::fonts::terminal_font_size(self.size.unwrap_or(default), default)
    }
}
/// How the window focuses this terminal.
pub type FocusRestore = Rc<dyn Fn()>;

/// App-local focus bridge for this retained terminal, never window activation.
#[derive(Clone)]
pub struct TerminalFocus {
    /// Hands the window the one way to focus this terminal, whatever owns it
    /// (a native grid or a component sink): the app stores the closure.
    pub register: Rc<dyn Fn(FocusRestore)>,
    /// The terminal reports that it took the keyboard.
    pub focused: Rc<dyn Fn()>,
    /// Whether this terminal is the window's focused content right now: app
    /// shortcuts (Shift+Enter) must not answer while a composer is focused.
    pub is_focused: Rc<dyn Fn() -> bool>,
    /// Some content owns the keyboard (the terminal may not).
    pub content_focused: Rc<dyn Fn() -> bool>,
}
/// Exact acquired workspace/controller custody, shared by all projections.
#[derive(Clone)]
pub struct TerminalLeaf {
    controller: TerminalController,
    scope: TerminalScope,
    opener: PtyOpener,
    font: Option<Rc<dyn Fn() -> TerminalFont>>,
    observation: Rc<RefCell<Option<body::Observation>>>,
    composing: Option<Signal<bool>>,
    external_confirmation: bool,
    external_input_recovery: bool,
    visible: Option<Rc<dyn Fn() -> bool>>,
    touch_keys: Option<Memo<bool>>,
    focus: Option<TerminalFocus>,
    file_open: Option<octarium_ui_text::markdown::FileOpenSink>,
}
impl TerminalLeaf {
    pub fn new(controller: TerminalController, scope: TerminalScope, opener: PtyOpener) -> Self {
        Self {
            controller,
            scope,
            opener,
            font: None,
            observation: Rc::new(RefCell::new(None)),
            composing: None,
            external_confirmation: false,
            external_input_recovery: false,
            visible: None,
            touch_keys: None,
            focus: None,
            file_open: None,
        }
    }
    pub fn with_file_open(mut self, open: octarium_ui_text::markdown::FileOpenSink) -> Self {
        self.file_open = Some(open);
        self
    }
    pub fn with_focus(mut self, focus: TerminalFocus) -> Self {
        self.focus = Some(focus);
        self
    }
    /// Bind before projecting. Retired owners clear only their own pin; the
    /// application aggregates distinct pins rather than sharing one write slot.
    pub fn with_composing(mut self, composing: Signal<bool>) -> Self {
        self.composing = Some(composing);
        self
    }
    /// Present `TerminalActions`' guarded decision through the window's one
    /// Dialog. The retained body still owns generation, IME and process custody.
    pub fn with_external_confirmation(mut self) -> Self {
        self.external_confirmation = true;
        self
    }
    /// Present input failures through the window's toast host using
    /// `terminal_input_recovery`, instead of a row inside the terminal.
    pub fn with_external_input_recovery(mut self) -> Self {
        self.external_input_recovery = true;
        self
    }
    /// Bind the actual Dock visibility before projecting. Hidden observations
    /// continue parsing and settling operations, but produce no display frames.
    pub fn with_visibility(mut self, visible: impl Fn() -> bool + 'static) -> Self {
        self.visible = Some(Rc::new(visible));
        self
    }
    /// Show touch shortcuts in the retained terminal when the shell is compact.
    pub fn with_touch_keys(mut self, visible: Memo<bool>) -> Self {
        self.touch_keys = Some(visible);
        self
    }
    pub fn with_font(mut self, font: impl Fn() -> TerminalFont + 'static) -> Self {
        self.font = Some(Rc::new(font));
        self
    }
}
#[cfg(test)]
fn state_label(state: crate::controller::TerminalState, exit: Option<u32>) -> String {
    use crate::controller::TerminalState;
    match state {
        TerminalState::Idle => "Not started".into(),
        TerminalState::Launching => "Launching".into(),
        TerminalState::Running => "Running".into(),
        TerminalState::Exited => exit.map_or_else(
            || "Exited".into(),
            |code| format!("Exited with code {code}"),
        ),
        TerminalState::Closing => "Closing".into(),
        TerminalState::CloseFailed => "Close not confirmed".into(),
        TerminalState::Closed => "Closed".into(),
        TerminalState::Failed => "Failed".into(),
    }
}
fn next_request(requests: &Cell<u64>) -> u64 {
    let next = requests.get().wrapping_add(1).max(1);
    requests.set(next);
    next
}
