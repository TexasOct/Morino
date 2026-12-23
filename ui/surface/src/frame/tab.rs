//! Tab transfer vocabulary: preparation, polling and settle stages.

use std::{
    any::Any,
    fmt::{Debug, Formatter},
};

/// The first answer to a drop.
pub enum Preparation {
    /// Nothing to wait for; the host may commit now.
    Ready,
    /// The feature started asynchronous work: the host must poll it and
    /// hand this pending value back to [`PollResult`].
    Waiting(Box<dyn Any>),
    /// The feature refused this drop.
    Refused,
}

impl Debug for Preparation {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => formatter.write_str("Ready"),
            Self::Waiting(_) => formatter.write_str("Waiting(..)"),
            Self::Refused => formatter.write_str("Refused"),
        }
    }
}

/// What polling a prepared transfer settled on.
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
