use std::{
    error::Error,
    fmt::{Display, Formatter},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    event::Level,
    identity::{IdentityKind, LogContext, OpaqueRef},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticScope {
    Startup,
    Sessions,
    Wire,
    Workspace,
    #[serde(rename(deserialize = "files_terminal"))]
    FilesAndTerminal,
    UiPerformance,
}

impl DiagnosticScope {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Sessions => "sessions",
            Self::Wire => "wire",
            Self::Workspace => "workspace",
            Self::FilesAndTerminal => "files_terminal",
            Self::UiPerformance => "ui_performance",
        }
    }

    pub(crate) fn matches(self, target: &str) -> bool {
        let prefix = |name: &str| {
            target == name
                || target
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with("::"))
        };
        match self {
            Self::Startup => prefix("octarium::app"),
            Self::Sessions => prefix("octarium::runtime") && !prefix("octarium::runtime::wire"),
            Self::Wire => prefix("octarium::runtime::wire"),
            Self::Workspace => prefix("octarium::workspace") || prefix("octarium::persistence"),
            Self::FilesAndTerminal => prefix("octarium::files") || prefix("octarium::terminal"),
            Self::UiPerformance => prefix("octarium::ui"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticError {
    InvalidDuration,
    EmptyScope,
    InvalidLevel,
    Closed,
}

impl Display for DiagnosticError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl Error for DiagnosticError {}

/// One active, expiring configuration per logger. Reconfiguration preserves expiry.
#[derive(Clone, Debug)]
pub struct DiagnosticOptions {
    pub(crate) scopes: Vec<DiagnosticScope>,
    pub(crate) level: Level,
    pub(crate) duration: Duration,
}

impl DiagnosticOptions {
    pub fn new(scopes: &[DiagnosticScope]) -> Result<Self, DiagnosticError> {
        if scopes.is_empty() || scopes.len() > 6 {
            return Err(DiagnosticError::EmptyScope);
        }
        let mut unique = Vec::with_capacity(6);
        for scope in scopes {
            if !unique.contains(scope) {
                unique.push(*scope);
            }
        }
        Ok(Self {
            scopes: unique,
            level: Level::Debug,
            duration: Duration::from_secs(15 * 60),
        })
    }

    pub fn with_level(mut self, level: Level) -> Result<Self, DiagnosticError> {
        if !matches!(level, Level::Debug | Level::Trace) {
            return Err(DiagnosticError::InvalidLevel);
        }
        self.level = level;
        Ok(self)
    }

    pub fn with_duration(mut self, duration: Duration) -> Result<Self, DiagnosticError> {
        if duration.is_zero() || duration > Duration::from_secs(3600) {
            return Err(DiagnosticError::InvalidDuration);
        }
        self.duration = duration;
        Ok(self)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DiagnosticStatus {
    scopes: Vec<DiagnosticScope>,
    level: Level,
    remaining_ms: u64,
}

impl DiagnosticStatus {
    pub fn scopes(&self) -> &[DiagnosticScope] {
        &self.scopes
    }
    pub fn level(&self) -> Level {
        self.level
    }
    pub fn remaining(&self) -> Duration {
        Duration::from_millis(self.remaining_ms)
    }
}

pub(crate) struct ActiveDiagnostic {
    pub(crate) scopes: Vec<DiagnosticScope>,
    pub(crate) level: Level,
    pub(crate) deadline: Instant,
}

impl ActiveDiagnostic {
    pub(crate) fn status(&self, now: Instant) -> DiagnosticStatus {
        DiagnosticStatus {
            scopes: self.scopes.clone(),
            level: self.level,
            remaining_ms: self
                .deadline
                .saturating_duration_since(now)
                .as_millis()
                .min(u64::MAX as u128) as u64,
        }
    }
}

/// Owned consistent diagnostic-control observation. Generation is scoped to one Logger instance.
#[derive(Clone, Debug)]
pub struct DiagnosticObservation {
    pub(crate) generation: u64,
    pub(crate) active: Option<DiagnosticStatus>,
    pub(crate) operation: Option<OpaqueRef>,
}
impl DiagnosticObservation {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn active(&self) -> Option<&DiagnosticStatus> {
        self.active.as_ref()
    }
    pub fn with_context(&self, context: LogContext) -> LogContext {
        match &self.operation {
            Some(operation) => context.with_reference(IdentityKind::Operation, operation.clone()),
            None => context,
        }
    }
    pub fn context(&self) -> LogContext {
        match &self.operation {
            Some(operation) => {
                LogContext::new().with_reference(IdentityKind::Operation, operation.clone())
            }
            None => LogContext::new(),
        }
    }
}
