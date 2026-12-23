//! Pi process instrumentation; observation custody is agent-neutral.
use octarium_agent_protocol::observation::EVENT_OBSERVED;
use octarium_logging::{EventSpec, FieldKind, FieldSpec, Level};
pub static PROCESS_SPAWNED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.process.spawned",
    "Runtime process spawned",
    &[
        FieldSpec::new("child_pid", FieldKind::Unsigned),
        FieldSpec::new("node_version", FieldKind::Version),
        FieldSpec::new("pi_version", FieldKind::Version),
        FieldSpec::new(
            "launch_source",
            FieldKind::Label(&["shared_runtime", "explicit_executable"]),
        ),
    ],
);
pub static PROCESS_EXITED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.process.exited",
    "Runtime process exit observed",
    &[
        FieldSpec::new("forced", FieldKind::Boolean),
        FieldSpec::new("has_exit_code", FieldKind::Boolean),
        FieldSpec::new("exit_code_magnitude", FieldKind::Unsigned),
        FieldSpec::new("exit_code_negative", FieldKind::Boolean),
    ],
);
pub static STOP_REQUESTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.stop.requested",
    "Runtime stop requested",
    &[
        FieldSpec::new("origin", FieldKind::Label(&["release", "explicit_stop"])),
        FieldSpec::new("grace_ms", FieldKind::Unsigned),
    ],
);
const COMMAND_FIELDS: &[FieldSpec] = &[
    FieldSpec::new(
        "kind",
        FieldKind::Label(&[
            "prompt",
            "steer",
            "follow_up",
            "abort",
            "clear_queue",
            "get_state",
            "get_messages",
            "get_entries",
            "set_model",
            "set_thinking_level",
            "compact",
            "extension_ui_response",
            "unknown",
        ]),
    ),
    FieldSpec::new(
        "reason",
        FieldKind::Label(&[
            "none",
            "not_running",
            "backpressure",
            "disconnected",
            "stopping",
            "invalid",
            "io",
            "unknown",
        ]),
    ),
    FieldSpec::new("duration_ms", FieldKind::Unsigned),
];
pub static COMMAND_ADMITTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.command.admitted",
    "Runtime command admitted to transport",
    COMMAND_FIELDS,
);
pub static COMMAND_REJECTED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.command.rejected",
    "Runtime transport admission rejected",
    COMMAND_FIELDS,
);
pub static COMMAND_WRITTEN: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.command.written",
    "Runtime command written to stdin",
    COMMAND_FIELDS,
);
pub static COMMAND_WRITE_FAILED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.command.write_failed",
    "Runtime stdin write failed",
    COMMAND_FIELDS,
);
pub static PROTOCOL_INVALID: EventSpec = EventSpec::new(
    "octarium::runtime::wire",
    Level::Warn,
    "runtime.protocol.invalid",
    "Invalid runtime protocol record",
    &[
        FieldSpec::new("count", FieldKind::Unsigned),
        FieldSpec::new("size_bytes", FieldKind::Unsigned),
        FieldSpec::new("size_lower_bound_bytes", FieldKind::Unsigned),
        FieldSpec::new(
            "kind",
            FieldKind::Label(&["malformed", "oversized", "unterminated"]),
        ),
    ],
)
.with_advisory_limit();
pub static OUTPUT_TRUNCATED: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Warn,
    "runtime.output.truncated",
    "Runtime output delivery truncated",
    &[
        FieldSpec::new("dropped_count", FieldKind::Unsigned),
        FieldSpec::new("phase", FieldKind::Label(&["reap"])),
    ],
);
pub static INVENTORY: &[&EventSpec] = &[
    &EVENT_OBSERVED,
    &PROCESS_SPAWNED,
    &PROCESS_EXITED,
    &STOP_REQUESTED,
    &COMMAND_ADMITTED,
    &COMMAND_REJECTED,
    &COMMAND_WRITTEN,
    &COMMAND_WRITE_FAILED,
    &PROTOCOL_INVALID,
    &OUTPUT_TRUNCATED,
];
pub(crate) fn command_kind(value: &str) -> &'static str {
    match value {
        "prompt" => "prompt",
        "steer" => "steer",
        "follow_up" => "follow_up",
        "abort" => "abort",
        "clear_queue" => "clear_queue",
        "get_state" => "get_state",
        "get_messages" => "get_messages",
        "get_entries" => "get_entries",
        "set_model" => "set_model",
        "set_thinking_level" => "set_thinking_level",
        "compact" => "compact",
        "extension_ui_response" => "extension_ui_response",
        _ => "unknown",
    }
}
#[cfg(test)]
mod tests {
    use super::INVENTORY;
    #[test]
    fn inventory_valid() {
        octarium_logging::validate_inventory(INVENTORY).unwrap();
    }
}
