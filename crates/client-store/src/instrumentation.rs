//! Actual writer publication and first retirement outcome only.
use morino_logging::{FieldKind, FieldSpec};

morino_logging::events! {
    pub static INVENTORY = {
        pub WRITER_SNAPSHOT: Debug, "morino::persistence", "diagnostic.writer.snapshot", "Current admitted preference writer state", { "admitted_revision" => Unsigned, "persisted_revision" => Unsigned, "pending" => Boolean, "retirement_phase" => Label(&["active", "retiring", "terminal"]) };
        pub PREFERENCES_FLUSHED: Debug, "morino::persistence", "persistence.preferences.flushed", "Client preference write completed", [FIELDS];
        pub PREFERENCES_FAILED: Error, "morino::persistence", "persistence.preferences.failed", "Client preference write failed", [FIELDS];
        pub WRITER_FINALIZED: Info, "morino::persistence", "persistence.writer.finalized", "Original writer physically retired", [FIELDS];
        pub WRITER_FAILED: Error, "morino::persistence", "persistence.writer.failed", "Original writer finalization failed", [FIELDS];
    }
}
const FIELDS: &[FieldSpec] = &[
    FieldSpec::new("revision", FieldKind::Unsigned),
    FieldSpec::new("preferences_present", FieldKind::Boolean),
    FieldSpec::new("navigation_present", FieldKind::Boolean),
    FieldSpec::new("fonts_present", FieldKind::Boolean),
    FieldSpec::new("syntax_present", FieldKind::Boolean),
    FieldSpec::new("snapshot_count", FieldKind::Unsigned),
    FieldSpec::new("file_language_count", FieldKind::Unsigned),
    FieldSpec::new("removal_count", FieldKind::Unsigned),
    FieldSpec::new("duration_ms", FieldKind::Unsigned),
    FieldSpec::new("retirement_complete", FieldKind::Boolean),
    FieldSpec::new(
        "outcome",
        FieldKind::Label(&["persisted", "failed", "timed_out"]),
    ),
    FieldSpec::new(
        "reason",
        FieldKind::Label(&[
            "unknown",
            "deadline_exceeded",
            "not_activated",
            "validation",
            "io",
            "encoding",
        ]),
    ),
    FieldSpec::new("effect", FieldKind::Label(&["uncertain", "confirmed"])),
];

#[cfg(test)]
mod tests {
    use super::INVENTORY;
    #[test]
    fn inventory_valid() {
        morino_logging::validate_inventory(INVENTORY).unwrap();
    }
}
