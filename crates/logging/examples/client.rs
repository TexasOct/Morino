//! `cargo run -p octarium-logging --example client --locked --offline`
use std::{error::Error, time::Duration};

use octarium_logging::{
    BuildInfo, DiagnosticOptions, DiagnosticScope, EventSource, EventSpec, FieldKind, FieldSpec,
    IdentityKind, Level, LogContext, LoggingOptions, start,
};

static COMPLETED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.request.completed",
    "Request completed",
    &[
        FieldSpec::new(
            "outcome",
            FieldKind::Label(&["completed", "cancelled", "failed"]),
        ),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);
static APPLIED: EventSpec = EventSpec::new(
    "octarium::runtime::wire",
    Level::Trace,
    "runtime.event.applied",
    "Runtime event applied",
    &[FieldSpec::new(
        "kind",
        FieldKind::Label(&["message_end", "agent_settled"]),
    )],
);

fn main() -> Result<(), Box<dyn Error>> {
    let options =
        LoggingOptions::from_environment().with_build(BuildInfo::new(env!("CARGO_PKG_VERSION"))?);
    let guard = start(options)?;
    let logger = guard.logger();
    // Canonical inputs remain private. Include owner/service scopes for request IDs.
    let service = logger
        .reference(IdentityKind::Service, None, "example-service")
        .unwrap();
    let session = logger
        .reference(IdentityKind::Session, Some(&service), "private-session-id")
        .unwrap();
    let owner = logger
        .reference(IdentityKind::RuntimeOwner, Some(&service), "example-owner")
        .unwrap();
    let context = LogContext::new()
        .with_reference(IdentityKind::Service, service)
        .with_reference(IdentityKind::Session, session)
        .with_generation(1)
        .with_observation(owner, 1, EventSource::Synthetic);
    logger.emit(&COMPLETED, &context, |fields| {
        fields
            .label("outcome", "completed")
            .unsigned("duration_ms", 25);
    });
    logger.start_diagnostic(
        DiagnosticOptions::new(&[DiagnosticScope::Wire])?.with_level(Level::Trace)?,
    )?;
    logger.emit(&APPLIED, &context, |fields| {
        fields.label("kind", "agent_settled");
    });
    logger.end_diagnostic();
    if let Some(directory) = logger.directory() {
        // Explicit interactive example output, not an application log record.
        println!("Logs: {}", directory.display());
    }
    let report = guard.shutdown(Duration::from_millis(500));
    if !report.is_completed() {
        eprintln!("Logging shutdown did not complete within its budget");
    }
    Ok(())
}
