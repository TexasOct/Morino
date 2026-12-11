//! Dock tab values shared by the plugin contract.
//!
//! Appearance and commands live in [`plugin`](crate::plugin). This module
//! keeps the owned values a tab exchanges with the window: the states a drop
//! passes through and the reservation a close settles in. Nothing here
//! describes a resource kind, a mark or a theme token.

pub mod activity;

/// How far a drop got before the host commits it.
pub enum Preparation {
    /// Nothing to wait for; the host may commit now.
    Ready,
    /// The feature started asynchronous work: the host must poll it and
    /// hand this pending value back to [`TabDrag::poll`].
    Waiting(Box<dyn std::any::Any>),
    /// The feature refused this drop.
    Refused,
}

impl std::fmt::Debug for Preparation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => formatter.write_str("Ready"),
            Self::Waiting(_) => formatter.write_str("Waiting(..)"),
            Self::Refused => formatter.write_str("Refused"),
        }
    }
}

/// Where a waiting drop stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollResult {
    Waiting,
    Ready,
    /// A newer activation superseded this drop; do not commit it.
    Cancelled,
    Failed(String),
}

/// The stage a settled close is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettlePhase {
    Selection,
    Host,
}
