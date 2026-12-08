//! Window-scoped close orchestration: prompts, phases and the custody queue.
//!
//! The host owns the queue and settlement; a feature crate owns what a close
//! asks and how it runs. Nothing here names a resource kind, a workspace or a
//! window state.
use octarium_i18n::message::{MessageId, UiText};

mod confirmation;
mod dialog;
mod execution;
mod presenter;
pub use confirmation::{WindowClose, WindowCloseRequest};
pub use dialog::{CloseDialogEntry, close_dialog};
pub use execution::{CloseExecution, CloseHost, CloseJobs};
pub use presenter::{CloseCopy, CloseSource, close_presenter};

#[cfg(test)]
mod tests;

/// One structured item rendered inside a close confirmation dialog (for
/// example a count of running sessions or unsaved files).
#[derive(Clone, Debug, PartialEq)]
pub struct ClosePromptItem {
    pub icon: &'static str,
    pub label: UiText,
    pub danger: bool,
}

/// Caller- or resource-authored presentation for a close confirmation dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosePrompt {
    pub title: UiText,
    pub detail: UiText,
    pub confirm_label: UiText,
    pub cancel_label: Option<UiText>,
    pub danger: bool,
    pub icon: &'static str,
    pub items: Vec<ClosePromptItem>,
}

impl ClosePrompt {
    /// A close confirmation prompt with injected title and detail copy.
    pub fn new(title: UiText, detail: UiText) -> Self {
        Self {
            title,
            detail,
            confirm_label: UiText::message(MessageId::WorkspaceCloseTab),
            cancel_label: None,
            danger: true,
            icon: "triangle-alert",
            items: Vec::new(),
        }
    }

    pub fn with_confirm_label(mut self, label: UiText) -> Self {
        self.confirm_label = label;
        self
    }

    pub fn with_cancel_label(mut self, label: UiText) -> Self {
        self.cancel_label = Some(label);
        self
    }

    pub fn with_danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    pub fn with_icon(mut self, icon: &'static str) -> Self {
        self.icon = icon;
        self
    }

    pub fn with_items(mut self, items: Vec<ClosePromptItem>) -> Self {
        self.items = items;
        self
    }
}

impl Default for ClosePrompt {
    fn default() -> Self {
        Self::new(
            UiText::message(MessageId::WorkspaceCloseTab),
            UiText::message(MessageId::WorkspaceCloseExplanation),
        )
    }
}

/// The custody stage of one admitted close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosePhase {
    Confirming,
    Pending,
    Failed(String),
    /// The mutation may have run. Keep custody and prohibit another close.
    Unknown(String),
}

/// One admitted close: its exact capture, prompt, phase and visibility.
#[derive(Clone, Debug, PartialEq)]
pub struct CloseRequest<C> {
    pub id: u64,
    scope: u64,
    pub capture: C,
    pub phase: ClosePhase,
    pub prompt: ClosePrompt,
    /// Explicit prompts stay visible while settling. Direct requests only
    /// present actual decisions or exceptional outcomes.
    pub show_progress: bool,
}

/// The window's close custody queue. Admission, cancellation and settlement
/// are bookkeeping only: no resource is executed from here.
#[derive(Clone, PartialEq)]
pub struct CloseQueue<C> {
    next: u64,
    pub unavailable: bool,
    pub requests: Vec<CloseRequest<C>>,
}

impl<C> Default for CloseQueue<C> {
    fn default() -> Self {
        Self {
            next: 0,
            unavailable: false,
            requests: Vec::new(),
        }
    }
}

impl<C: Clone + PartialEq> CloseQueue<C> {
    /// Append retained close work after the registered window summaries.
    pub fn window_requirement(
        &self,
        prompt: ClosePrompt,
        mut items: Vec<ClosePromptItem>,
    ) -> CloseKind {
        if self
            .requests
            .iter()
            .any(|request| matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_)))
        {
            items.push(ClosePromptItem {
                icon: "clock",
                label: UiText::message(MessageId::WindowCloseClosingPending),
                danger: false,
            });
        }
        if items.is_empty() {
            CloseKind::Direct
        } else {
            CloseKind::Confirm(prompt.with_items(items))
        }
    }

    /// Admits a close whose prompt stays visible while it settles.
    pub fn request(&mut self, scope: u64, capture: C, prompt: ClosePrompt) -> Option<u64> {
        self.enqueue(scope, capture, prompt, true)
    }

    /// The request the dialog shows, newest first: progress a caller asked to
    /// show, a terminal outcome, or a decision the resource still owns.
    pub fn foreground(&self, decisions: &[u64]) -> Option<&CloseRequest<C>> {
        self.requests.iter().rev().find(|request| {
            request.show_progress
                || matches!(
                    request.phase,
                    ClosePhase::Failed(_) | ClosePhase::Unknown(_)
                )
                || decisions.contains(&request.id)
        })
    }

    /// Admits one close. A pending original is never replaced or replayed by a
    /// new click, even when the queue is at capacity.
    pub fn enqueue(
        &mut self,
        scope: u64,
        capture: C,
        prompt: ClosePrompt,
        show_progress: bool,
    ) -> Option<u64> {
        if self.requests.iter().any(|request| request.scope == scope) {
            return None;
        }
        let Some(id) = self.next.checked_add(1).filter(|_| self.requests.len() < 8) else {
            self.unavailable = true;
            return None;
        };
        self.next = id;
        self.requests.push(CloseRequest {
            id,
            scope,
            capture,
            phase: ClosePhase::Confirming,
            prompt,
            show_progress,
        });
        Some(id)
    }

    pub fn cancel(&mut self, id: u64) {
        self.requests.retain(|request| {
            request.id != id
                || matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_))
        });
    }

    pub fn cancel_pending(&mut self, id: u64, capture: &C) -> bool {
        let Some(index) = self.requests.iter().position(|request| {
            request.id == id && &request.capture == capture && request.phase == ClosePhase::Pending
        }) else {
            return false;
        };
        self.requests.remove(index);
        true
    }

    /// Exactly-once admission. The host retains this capture and receipt even
    /// when the user navigates elsewhere; no mutation is replayed here.
    pub fn confirm(&mut self, id: u64) -> Option<C> {
        let request = self
            .requests
            .iter_mut()
            .find(|request| request.id == id && request.phase == ClosePhase::Confirming)?;
        request.phase = ClosePhase::Pending;
        Some(request.capture.clone())
    }

    pub fn invalidate(&mut self, id: u64) {
        if let Some(request) = self
            .requests
            .iter_mut()
            .find(|request| request.id == id && request.phase == ClosePhase::Confirming)
        {
            // An empty reason uses the typed, localized unavailable explanation.
            request.phase = ClosePhase::Failed(String::new());
        }
    }

    pub fn fail(&mut self, id: u64, capture: &C, error: String, unknown: bool) -> bool {
        let Some(request) = self.requests.iter_mut().find(|request| {
            request.id == id
                && &request.capture == capture
                && matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_))
        }) else {
            return false;
        };
        request.phase = if unknown {
            ClosePhase::Unknown(error)
        } else {
            ClosePhase::Failed(error)
        };
        true
    }

    pub fn resolve(&mut self, id: u64, capture: &C) -> bool {
        let Some(index) = self.requests.iter().position(|request| {
            request.id == id
                && &request.capture == capture
                && matches!(request.phase, ClosePhase::Pending | ClosePhase::Unknown(_))
        }) else {
            return false;
        };
        self.requests.remove(index);
        true
    }
}

/// What closing one resource means before the user has been asked.
#[derive(Clone, Debug, PartialEq)]
pub enum CloseKind {
    /// Close without asking and without an operation to run.
    Direct,
    /// Ask first; the prompt copy belongs to the feature crate.
    Confirm(ClosePrompt),
    /// Ask with a save/discard/keep decision owned by the resource.
    Decide(ClosePrompt),
}

impl CloseKind {
    /// Files are asked about before processes are stopped.
    pub fn order(&self) -> CloseOrder {
        match self {
            Self::Direct | Self::Confirm(_) => CloseOrder::Process,
            Self::Decide(_) => CloseOrder::Decision,
        }
    }

    pub fn prompt(&self) -> Option<&ClosePrompt> {
        match self {
            Self::Direct => None,
            Self::Confirm(prompt) | Self::Decide(prompt) => Some(prompt),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CloseOrder {
    /// Unsaved-file decisions run first.
    Decision,
    /// Sessions and terminal processes stop after them.
    Process,
}

/// The user's answer to a [`CloseKind::Decide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    Save,
    Discard,
    KeepOpen,
}

/// Where one running close is, polled by the host without re-encoding it.
#[derive(Clone, Debug, PartialEq)]
pub enum CloseProgress {
    Pending,
    Closed,
    Cancelled,
    Failed { error: String, unknown: bool },
}

/// One resource's close operation, owned across frames by the host.
///
/// Object safe: the host erases it once into [`CloseHandle`].
pub trait CloseJob: 'static {
    fn poll(&self) -> CloseProgress;
    fn decide(&self, decision: CloseDecision) -> Result<(), String>;
    /// Whether the host must collect a save/discard decision before polling on.
    fn needs_decision(&self) -> bool {
        false
    }
}

/// The host's handle to an admitted close operation.
pub struct CloseHandle(Box<dyn CloseJob>);

impl CloseHandle {
    pub fn new(job: impl CloseJob) -> Self {
        Self(Box::new(job))
    }

    pub fn poll(&self) -> CloseProgress {
        self.0.poll()
    }

    pub fn decide(&self, decision: CloseDecision) -> Result<(), String> {
        self.0.decide(decision)
    }

    pub fn needs_decision(&self) -> bool {
        self.0.needs_decision()
    }
}

impl std::fmt::Debug for CloseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CloseHandle")
    }
}

const _: fn(&dyn CloseJob) = |_| {};
