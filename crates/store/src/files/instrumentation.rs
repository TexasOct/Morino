//! Physical save evidence and retained adoption are different facts.
use std::path::Path;

use octarium_domain::files::FileOperationError;
use octarium_logging::{
    EventSpec, FieldKind, FieldSpec, IdentityKind, Level, LogContext, Logger, OpaqueRef,
};
const FIELDS: &[FieldSpec] = &[
    FieldSpec::new("file_ref", FieldKind::Reference),
    FieldSpec::new("write_generation", FieldKind::Unsigned),
    FieldSpec::new("duration_ms", FieldKind::Unsigned),
    FieldSpec::new("target", FieldKind::Label(&["existing", "recreate"])),
    FieldSpec::new(
        "reason",
        FieldKind::Label(&[
            "none",
            "denied",
            "missing",
            "nonregular",
            "encoding",
            "binary",
            "size_limit",
            "line_limit",
            "conflict",
            "changed_during_operation",
            "read_failed",
            "write_failed",
        ]),
    ),
    FieldSpec::new(
        "disposition",
        FieldKind::Label(&[
            "no_op",
            "busy",
            "not_loaded",
            "conflict",
            "recreate",
            "admitted",
        ]),
    ),
    FieldSpec::new("changed_during_save", FieldKind::Boolean),
    FieldSpec::new("dirty_after_adoption", FieldKind::Boolean),
];
pub(super) static SAVE_WRITTEN: EventSpec = EventSpec::new(
    "octarium::files",
    Level::Info,
    "files.save.written",
    "Physical file write completed",
    FIELDS,
);
pub(super) static SAVE_FAILED: EventSpec = EventSpec::new(
    "octarium::files",
    Level::Error,
    "files.save.failed",
    "Physical file write failed",
    FIELDS,
);
pub(super) static SAVE_DISPOSITION: EventSpec = EventSpec::new(
    "octarium::files",
    Level::Debug,
    "files.save.disposition",
    "File save disposition observed",
    FIELDS,
);
pub(super) static SAVE_ADOPTED: EventSpec = EventSpec::new(
    "octarium::files",
    Level::Debug,
    "files.save.adopted",
    "File write result adopted",
    FIELDS,
);
pub(super) static SAVE_DISCARDED: EventSpec = EventSpec::new(
    "octarium::files",
    Level::Debug,
    "files.save.discarded",
    "Stale file write result discarded",
    FIELDS,
);
pub static INVENTORY: &[&EventSpec] = &[
    &SAVE_WRITTEN,
    &SAVE_FAILED,
    &SAVE_DISPOSITION,
    &SAVE_ADOPTED,
    &SAVE_DISCARDED,
];
pub(super) fn reason(error: &FileOperationError) -> &'static str {
    match error {
        FileOperationError::Denied => "denied",
        FileOperationError::Missing => "missing",
        FileOperationError::NotRegularFile => "nonregular",
        FileOperationError::UnsupportedEncoding => "encoding",
        FileOperationError::Binary => "binary",
        FileOperationError::Oversized { .. } => "size_limit",
        FileOperationError::TooManyLines { .. } => "line_limit",
        FileOperationError::Conflict(_) => "conflict",
        FileOperationError::ChangedDuringOperation => "changed_during_operation",
        FileOperationError::ReadFailed(_) => "read_failed",
        FileOperationError::WriteFailed(_) => "write_failed",
    }
}
pub(super) fn context(
    logger: &Logger,
    workspace: &str,
    file: &Path,
) -> (LogContext, Option<OpaqueRef>) {
    let parent = logger.reference(IdentityKind::Workspace, None, workspace);
    let file_ref = logger.reference(
        IdentityKind::Operation,
        parent.as_ref(),
        &file.to_string_lossy(),
    );
    let mut context = LogContext::new();
    if let Some(parent) = parent {
        context = context.with_reference(IdentityKind::Workspace, parent);
    }
    (context, file_ref)
}
#[cfg(test)]
mod tests {
    use super::INVENTORY;
    #[test]
    fn inventory_valid() {
        octarium_logging::validate_inventory(INVENTORY).unwrap();
    }
}
