//! Explicit operation capture, not a logger registry or business authority.
use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use crate::{
    event::{EventFields, EventSpec, Level},
    identity::LogContext,
    runtime::{EmitOutcome, Logger},
};

thread_local! {
    static CURRENT: RefCell<Option<LogScope>> = const { RefCell::new(None) };
}

/// Reviewed call origin; does not grant business authority or alter deadlines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OperationOrigin {
    #[default]
    Interactive,
    Restore,
}

/// A cloned logger and already-reviewed context, explicitly bound at an operation boundary.
/// Capture and rebind at task/callback/channel boundaries; no ambient payload fields are inherited.
#[derive(Clone, Debug)]
pub struct LogScope {
    logger: Logger,
    context: LogContext,
    started: std::time::Instant,
    origin: OperationOrigin,
}

impl LogScope {
    pub fn new(logger: Logger, context: LogContext) -> Self {
        Self {
            logger,
            context,
            started: std::time::Instant::now(),
            origin: OperationOrigin::Interactive,
        }
    }

    pub fn with_origin(mut self, origin: OperationOrigin) -> Self {
        self.origin = origin;
        self
    }
    pub fn origin(&self) -> OperationOrigin {
        self.origin
    }

    pub fn with_start(mut self, started: std::time::Instant) -> Self {
        self.started = started;
        self
    }
    pub fn started(&self) -> std::time::Instant {
        self.started
    }
    pub fn context(&self) -> &LogContext {
        &self.context
    }

    /// Returns the current explicit scope, without creating a logger when absent.
    pub fn capture() -> Option<Self> {
        CURRENT.with(|current| current.borrow().clone())
    }

    /// Bind only for this synchronous call. Outer scope is restored even on unwind.
    pub fn run<R>(&self, operation: impl FnOnce() -> R) -> R {
        let previous = CURRENT.with(|current| current.replace(Some(self.clone())));
        let _restore = Restore(previous);
        operation()
    }

    /// Bind during each poll, restoring the polling thread's previous scope before returning.
    /// The wrapper may migrate threads whenever its underlying future is Send.
    pub fn instrument<F: Future>(&self, future: F) -> ScopedFuture<F> {
        ScopedFuture {
            scope: self.clone(),
            future: Box::pin(future),
        }
    }
}

struct Restore(Option<LogScope>);
impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.with(|current| {
            current.replace(self.0.take());
        });
    }
}

/// A future with explicit per-poll safe logging context. No entered guard crosses an await.
#[must_use = "futures do nothing unless polled"]
pub struct ScopedFuture<F> {
    scope: LogScope,
    future: Pin<Box<F>>,
}
impl<F: Future> Future for ScopedFuture<F> {
    type Output = F::Output;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.scope.run(|| this.future.as_mut().poll(cx))
    }
}

/// Macro support using the same safe facade as explicit-handle clients.
#[doc(hidden)]
pub fn emit_scoped(
    spec: &'static EventSpec,
    level: Option<Level>,
    fields: impl FnOnce(&mut EventFields),
) -> EmitOutcome {
    let Some(scope) = LogScope::capture() else {
        return EmitOutcome::MissingScope;
    };
    emit_checked(&scope.logger, &scope.context, spec, level, fields)
}

#[doc(hidden)]
pub fn emit_checked(
    logger: &Logger,
    context: &LogContext,
    spec: &'static EventSpec,
    level: Option<Level>,
    fields: impl FnOnce(&mut EventFields),
) -> EmitOutcome {
    if level.is_some_and(|level| level != spec.level()) {
        return EmitOutcome::LevelMismatch;
    }
    logger.emit(spec, context, fields)
}
