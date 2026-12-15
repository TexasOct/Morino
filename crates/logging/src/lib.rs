//! Safe, bounded local logging for headless workers and desktop executables.
//!
//! `start` creates an independent instance; `init_client` additionally installs
//! an explicit global tracing adapter. Only `Logger::emit` produces application
//! records. Ambient tracing messages/spans never bypass its safe field schema.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use octarium_logging::{
//!     EventSpec, FieldKind, FieldSpec, Level, LogContext, LoggingOptions, start,
//! };
//!
//! static SAVED: EventSpec = EventSpec::new(
//!     "octarium::files",
//!     Level::Info,
//!     "files.save.completed",
//!     "File save completed",
//!     &[FieldSpec::new("duration_ms", FieldKind::Unsigned)],
//! );
//! let guard = start(LoggingOptions::new().with_stderr(false))?;
//! guard.logger().emit(&SAVED, &LogContext::new(), |fields| {
//!     fields.unsigned("duration_ms", 12);
//! });
//! let report = guard.shutdown(Duration::from_millis(500));
//! assert!(report.is_completed());
//! # Ok::<(), octarium_logging::InitError>(())
//! ```
mod advisory;
mod color;
pub use color::ColorChoice;
mod delivery;
mod diagnostic;
mod event;
mod identity;
mod macros;
mod options;
mod record;
mod runtime;
mod scope;
mod storage;
pub use delivery::{SinkFailure, SinkHealth, SinkStatus};
pub use diagnostic::{
    DiagnosticError, DiagnosticObservation, DiagnosticOptions, DiagnosticScope, DiagnosticStatus,
};
pub use event::{
    EventFields, EventSpec, FieldKind, FieldSpec, Level, SchemaError, is_valid_version,
    validate_inventory,
};
pub use identity::{EventSource, IdentityKind, LogContext, OpaqueRef};
pub use options::{
    BuildInfo, Compilation, Distribution, LoggingOptions, OptionsError, ProcessRole, Profile,
    Retention,
};
pub use runtime::{
    EmitOutcome, Health, InitError, Logger, LoggingGuard, SafeTracingLayer, ShutdownReport,
    init_client, start,
};
pub use scope::{LogScope, OperationOrigin, ScopedFuture};
#[doc(hidden)]
pub use scope::{emit_checked, emit_scoped};
