//! What closing one panel means, and the job that carries it out.

use octarium_i18n::message::UiText;

#[derive(Clone, Debug, PartialEq)]
pub struct ClosePromptItem {
    pub label: UiText,
    pub weight: i32,
}

impl ClosePromptItem {
    pub fn new(label: UiText, weight: i32) -> Self {
        Self { label, weight }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClosePrompt {
    pub title: UiText,
    pub detail: Option<UiText>,
    pub confirm_label: UiText,
    pub cancel_label: UiText,
    pub items: Vec<ClosePromptItem>,
}

impl ClosePrompt {
    pub fn new(title: UiText, confirm_label: UiText, cancel_label: UiText) -> Self {
        Self {
            title,
            detail: None,
            confirm_label,
            cancel_label,
            items: Vec::new(),
        }
    }

    pub fn with_detail(mut self, detail: UiText) -> Self {
        self.detail = Some(detail);
        self
    }

    pub fn with_items(mut self, items: Vec<ClosePromptItem>) -> Self {
        self.items = items;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    Save,
    Discard,
    KeepOpen,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CloseKind {
    Direct,
    Confirm(ClosePrompt),
    Decide(ClosePrompt),
}

impl CloseKind {
    pub fn prompt(&self) -> Option<&ClosePrompt> {
        match self {
            Self::Direct => None,
            Self::Confirm(prompt) | Self::Decide(prompt) => Some(prompt),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseProgress {
    Pending,
    Closed,
    Cancelled,
    Failed(String),
}

impl CloseProgress {
    pub fn is_finished(&self) -> bool {
        !matches!(self, Self::Pending)
    }
}

pub trait CloseJob: 'static {
    fn poll(&self) -> CloseProgress;
    fn confirm(&self) -> Result<(), String>;
    fn cancel(&self) -> Result<(), String>;
    fn needs_decision(&self) -> bool {
        false
    }
    fn decide(&self, _decision: CloseDecision) -> Result<(), String> {
        Err("this close takes no decision".to_owned())
    }
}
