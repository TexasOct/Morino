use std::{
    collections::BTreeMap,
    io::{self, Write},
};

use serde::Serialize;

use crate::{
    event::{EventFields, EventSpec, Level, MAX_RECORD_BYTES, SafeValue},
    identity::LogContext,
    options::ProcessRole,
};

/// Preformatted bounded renderings; only the safe facade constructs these.
pub(crate) struct Record {
    pub(crate) sequence: u64,
    pub(crate) level: Level,
    pub(crate) text: Vec<u8>,
    pub(crate) json: Vec<u8>,
    pub(crate) stderr: Option<Vec<u8>>,
}

#[derive(Serialize)]
struct Envelope<'a> {
    schema_version: u32,
    timestamp: &'a str,
    uptime_ms: u64,
    run_id: &'a str,
    pid: u32,
    process_role: &'static str,
    record_seq: u64,
    level: Level,
    target: &'static str,
    event: &'static str,
    message: &'static str,
    context: &'a LogContext,
    fields: BTreeMap<&'static str, &'a SafeValue>,
}

pub(crate) struct BoundedBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl BoundedBuffer {
    pub(crate) fn new() -> Self {
        Self::with_limit(MAX_RECORD_BYTES)
    }
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(limit),
            limit,
        }
    }
    pub(crate) fn into_inner(self) -> Vec<u8> {
        self.bytes
    }
}

impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn render(
    spec: &'static EventSpec,
    fields: &EventFields,
    context: &LogContext,
    sequence: u64,
    run_id: &str,
    uptime_ms: u64,
    process_role: ProcessRole,
) -> Option<Record> {
    let timestamp = format!("{:.3}", jiff::Timestamp::now());
    let envelope = Envelope {
        schema_version: 1,
        timestamp: &timestamp,
        uptime_ms,
        run_id,
        pid: std::process::id(),
        process_role: process_role.as_str(),
        record_seq: sequence,
        level: spec.level,
        target: spec.target,
        event: spec.name,
        message: spec.message,
        context,
        fields: fields
            .values
            .iter()
            .map(|(key, value)| (*key, value))
            .collect(),
    };
    let mut json = BoundedBuffer::new();
    serde_json::to_writer(&mut json, &envelope).ok()?;
    json.write_all(b"\n").ok()?;
    let text = render_text(spec, fields, context, sequence, &timestamp, false)?;
    Some(Record {
        sequence,
        level: spec.level,
        text,
        stderr: None,
        json: json.into_inner(),
    })
}

/// ANSI overhead is separately bounded; plain files and JSONL retain the v1 byte limit.
pub(crate) fn color_stderr(
    record: &mut Record,
    spec: &'static EventSpec,
    fields: &EventFields,
    context: &LogContext,
) {
    // Reuse the timestamp from the already-rendered safe line so ANSI removal is byte-identical.
    let Some(timestamp) = std::str::from_utf8(&record.text)
        .ok()
        .and_then(|line| line.split_once(' ').map(|(timestamp, _)| timestamp))
    else {
        return;
    };
    record.stderr = render_text(spec, fields, context, record.sequence, timestamp, true);
}
fn render_text(
    spec: &'static EventSpec,
    fields: &EventFields,
    context: &LogContext,
    sequence: u64,
    timestamp: &str,
    color: bool,
) -> Option<Vec<u8>> {
    let mut text = BoundedBuffer::with_limit(if color {
        MAX_RECORD_BYTES * 2
    } else {
        MAX_RECORD_BYTES
    });
    let dim = if color { "\x1b[2m" } else { "" };
    let italic = if color { "\x1b[3m" } else { "" };
    let reset = if color { "\x1b[0m" } else { "" };
    let level = if color {
        match spec.level {
            Level::Trace => "\x1b[35m",
            Level::Debug => "\x1b[34m",
            Level::Info => "\x1b[32m",
            Level::Warn => "\x1b[33m",
            Level::Error => "\x1b[31m",
        }
    } else {
        ""
    };
    write!(
        &mut text,
        "{dim}{timestamp}{reset} {level}{:5}{reset} {dim}{}{reset} {} |",
        spec.level.name(),
        spec.target,
        spec.message
    )
    .ok()?;
    for (name, value) in context.primary() {
        write!(&mut text, " {italic}{name}{reset}{dim}={reset}{value}").ok()?;
    }
    for (name, value) in &fields.values {
        if omit_success_default(spec, name, value) {
            continue;
        }
        // Structured v1 retains fields.operation; human text distinguishes the
        // action from context.operation_id instead of flattening duplicate keys.
        let name = if *name == "operation" && !fields.values.iter().any(|(key, _)| *key == "action")
        {
            "action"
        } else {
            name
        };
        write!(&mut text, " {italic}{name}{reset}{dim}={reset}").ok()?;
        serde_json::to_writer(&mut text, value).ok()?;
    }
    writeln!(
        &mut text,
        " {italic}event{reset}{dim}={reset}{} {italic}record{reset}{dim}={reset}{sequence}",
        spec.name
    )
    .ok()?;
    Some(text.into_inner())
}

fn omit_success_default(spec: &EventSpec, name: &str, value: &SafeValue) -> bool {
    let successful = matches!(
        spec.name,
        "runtime.operation.completed" | "runtime.prompt.delivered" | "runtime.session.restored"
    );
    let SafeValue::Text(value) = value else {
        return false;
    };
    successful
        && matches!(
            (name, value.as_ref()),
            ("reason", "none")
                | ("kind", "command")
                | ("phase", "execute")
                | ("effect", "confirmed")
        )
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{BoundedBuffer, color_stderr, render};
    use crate::{
        event::{EventFields, EventSpec, FieldKind, FieldSpec, Level, MAX_RECORD_BYTES},
        identity::{EventSource, Identities, IdentityKind, LogContext},
        options::ProcessRole,
    };

    static OPENED: EventSpec = EventSpec::new(
        "octarium::runtime",
        Level::Info,
        "runtime.operation.completed",
        "Session opened",
        &[
            FieldSpec::new("operation", FieldKind::Label(&["open_session"])),
            FieldSpec::new("result", FieldKind::Label(&["opened"])),
            FieldSpec::new("reason", FieldKind::Label(&["none"])),
            FieldSpec::new("kind", FieldKind::Label(&["command"])),
            FieldSpec::new("phase", FieldKind::Label(&["execute"])),
            FieldSpec::new("effect", FieldKind::Label(&["confirmed"])),
        ],
    );

    static SPECS: [EventSpec; 5] = [
        EventSpec::new(
            "octarium::test",
            Level::Trace,
            "color.trace",
            "Safe trace",
            &[FieldSpec::new("count", FieldKind::Unsigned)],
        ),
        EventSpec::new(
            "octarium::test",
            Level::Debug,
            "color.debug",
            "Safe debug",
            &[FieldSpec::new("count", FieldKind::Unsigned)],
        ),
        EventSpec::new(
            "octarium::test",
            Level::Info,
            "color.info",
            "Safe info",
            &[FieldSpec::new("count", FieldKind::Unsigned)],
        ),
        EventSpec::new(
            "octarium::test",
            Level::Warn,
            "color.warn",
            "Safe warn",
            &[FieldSpec::new("count", FieldKind::Unsigned)],
        ),
        EventSpec::new(
            "octarium::test",
            Level::Error,
            "color.error",
            "Safe error",
            &[FieldSpec::new("count", FieldKind::Unsigned)],
        ),
    ];

    fn strip_ansi(value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut escape = false;
        for &byte in value {
            if byte == 27 {
                escape = true;
            } else if escape {
                if byte == b'm' {
                    escape = false;
                }
            } else {
                out.push(byte);
            }
        }
        out
    }

    #[test]
    fn text_disambiguates_action_and_operation_without_repeating_request_or_success_defaults() {
        let identities = Identities::new([1; 32]);
        let request = identities
            .reference(IdentityKind::Request, None, "1")
            .unwrap();
        let context = LogContext::new()
            .with_reference(IdentityKind::Operation, request.clone())
            .with_reference(IdentityKind::Request, request.clone());
        let mut fields = EventFields::new(&OPENED);
        fields
            .label("operation", "open_session")
            .label("result", "opened")
            .label("reason", "none")
            .label("kind", "command")
            .label("phase", "execute")
            .label("effect", "confirmed");
        let record = render(&OPENED, &fields, &context, 1, "run", 0, ProcessRole::Client).unwrap();
        let text = String::from_utf8(record.text).unwrap();
        assert!(
            text.contains(&format!("operation_id={}", request.as_str())),
            "{text}"
        );
        assert!(text.contains("action=\"open_session\""), "{text}");
        assert_eq!(text.matches(request.as_str()).count(), 1, "{text}");
        for default in ["reason=", "kind=", "phase=", "effect="] {
            assert!(!text.contains(default), "{text}");
        }
        let json: serde_json::Value = serde_json::from_slice(&record.json).unwrap();
        assert_eq!(json["context"]["operation_id"], request.as_str());
        assert_eq!(json["context"]["request_ref"], request.as_str());
        assert_eq!(json["fields"]["operation"], "open_session");
        assert_eq!(json["fields"]["reason"], "none");
        assert_eq!(json["fields"]["effect"], "confirmed");
        let mut colored =
            render(&OPENED, &fields, &context, 1, "run", 0, ProcessRole::Client).unwrap();
        color_stderr(&mut colored, &OPENED, &fields, &context);
        assert_eq!(strip_ansi(colored.stderr.as_ref().unwrap()), colored.text);
        assert!(!colored.text.contains(&27) && !colored.json.contains(&27));
    }

    #[test]
    fn action_and_operation_fields_never_collapse_to_duplicate_text_keys() {
        static BOTH: EventSpec = EventSpec::new(
            "octarium::test",
            Level::Info,
            "test.actions",
            "Actions",
            &[
                FieldSpec::new("action", FieldKind::Label(&["retry"])),
                FieldSpec::new("operation", FieldKind::Label(&["open_session"])),
            ],
        );
        let mut fields = EventFields::new(&BOTH);
        fields
            .label("action", "retry")
            .label("operation", "open_session");
        let record = render(
            &BOTH,
            &fields,
            &LogContext::new(),
            1,
            "run",
            0,
            ProcessRole::Client,
        )
        .unwrap();
        let text = std::str::from_utf8(&record.text).unwrap();
        assert_eq!(text.matches(" action=").count(), 1);
        assert!(text.contains(" operation=\"open_session\""));
        let json: serde_json::Value = serde_json::from_slice(&record.json).unwrap();
        assert_eq!(json["fields"]["operation"], "open_session");
        assert_eq!(json["fields"]["action"], "retry");
    }

    #[test]
    fn independent_request_and_failure_evidence_remain_visible() {
        let ids = Identities::new([2; 32]);
        let operation = ids
            .reference(IdentityKind::Operation, None, "batch")
            .unwrap();
        let request = ids
            .reference(IdentityKind::Request, None, "request")
            .unwrap();
        let context = LogContext::new()
            .with_reference(IdentityKind::Operation, operation.clone())
            .with_reference(IdentityKind::Request, request.clone());
        static FAILED: EventSpec = EventSpec::new(
            "octarium::runtime",
            Level::Error,
            "runtime.operation.failed",
            "Open failed",
            &[
                FieldSpec::new("reason", FieldKind::Label(&["permission_denied"])),
                FieldSpec::new("phase", FieldKind::Label(&["admission"])),
                FieldSpec::new("effect", FieldKind::Label(&["uncertain"])),
            ],
        );
        let mut fields = EventFields::new(&FAILED);
        fields
            .label("reason", "permission_denied")
            .label("phase", "admission")
            .label("effect", "uncertain");
        let record = render(&FAILED, &fields, &context, 1, "run", 0, ProcessRole::Client).unwrap();
        let text = String::from_utf8(record.text).unwrap();
        assert!(text.contains(operation.as_str()) && text.contains(request.as_str()));
        assert!(text.contains("reason=\"permission_denied\""));
        assert!(text.contains("phase=\"admission\""));
        assert!(text.contains("effect=\"uncertain\""));
    }

    #[test]
    fn five_levels_have_tracing_colors_and_identical_plain_semantics() {
        for (spec, code) in SPECS.iter().zip([35, 34, 32, 33, 31]) {
            let mut fields = EventFields::new(spec);
            fields.unsigned("count", 3);
            let mut record = render(
                spec,
                &fields,
                &LogContext::new(),
                7,
                "run",
                2,
                ProcessRole::Client,
            )
            .unwrap();
            assert!(record.stderr.is_none());
            color_stderr(&mut record, spec, &fields, &LogContext::new());
            let colored = record.stderr.as_ref().unwrap();
            let text = std::str::from_utf8(colored).unwrap();
            assert!(text.contains(&format!("\x1b[{code}m")));
            assert!(text.contains("\x1b[3mcount\x1b[0m\x1b[2m=\x1b[0m3"));
            assert_eq!(strip_ansi(colored), record.text);
            assert!(!record.text.contains(&27));
            assert!(!record.json.contains(&27));
            assert!(colored.len() <= MAX_RECORD_BYTES * 2);
        }
    }

    #[test]
    fn serde_writer_respects_exact_buffer_limits_before_allocating_past_them() {
        let mut exact = BoundedBuffer::with_limit(5);
        serde_json::to_writer(&mut exact, "abc").unwrap();
        assert!(exact.write_all(b"\n").is_err());
        assert_eq!(exact.into_inner(), b"\"abc\"");
        let mut short = BoundedBuffer::with_limit(4);
        assert!(serde_json::to_writer(&mut short, "abc").is_err());
        assert!(short.into_inner().len() <= 4);
    }

    #[test]
    fn serialization_rejects_oversize_without_invalid_partial_json() {
        const NAME: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
        static LARGE: EventSpec = EventSpec::new(
            NAME,
            Level::Info,
            NAME,
            NAME,
            &[
                FieldSpec::new("a", FieldKind::Label(&[NAME])),
                FieldSpec::new("b", FieldKind::Label(&[NAME])),
                FieldSpec::new("c", FieldKind::Label(&[NAME])),
                FieldSpec::new("d", FieldKind::Label(&[NAME])),
                FieldSpec::new("e", FieldKind::Label(&[NAME])),
                FieldSpec::new("f", FieldKind::Label(&[NAME])),
                FieldSpec::new("g", FieldKind::Label(&[NAME])),
                FieldSpec::new("h", FieldKind::Label(&[NAME])),
                FieldSpec::new("i", FieldKind::Label(&[NAME])),
                FieldSpec::new("j", FieldKind::Label(&[NAME])),
                FieldSpec::new("k", FieldKind::Label(&[NAME])),
                FieldSpec::new("l", FieldKind::Label(&[NAME])),
                FieldSpec::new("m", FieldKind::Label(&[NAME])),
                FieldSpec::new("n", FieldKind::Label(&[NAME])),
                FieldSpec::new("o", FieldKind::Label(&[NAME])),
                FieldSpec::new("p", FieldKind::Label(&[NAME])),
                FieldSpec::new("q", FieldKind::Label(&[NAME])),
                FieldSpec::new("r", FieldKind::Label(&[NAME])),
                FieldSpec::new("s", FieldKind::Label(&[NAME])),
                FieldSpec::new("t", FieldKind::Label(&[NAME])),
                FieldSpec::new("u", FieldKind::Label(&[NAME])),
                FieldSpec::new("v", FieldKind::Label(&[NAME])),
                FieldSpec::new("w", FieldKind::Label(&[NAME])),
                FieldSpec::new("x", FieldKind::Label(&[NAME])),
            ],
        );
        assert!(LARGE.validate().is_ok());
        let mut fields = EventFields::new(&LARGE);
        for field in LARGE.fields() {
            fields.label(field.name(), NAME);
        }
        let record = render(
            &LARGE,
            &fields,
            &LogContext::new(),
            1,
            "run-0-1-00000000000000000000000000000000",
            0,
            ProcessRole::Client,
        );
        if let Some(record) = record {
            assert!(record.json.len() <= MAX_RECORD_BYTES);
            serde_json::from_slice::<serde_json::Value>(&record.json).unwrap();
        }
        // A maximal safe context pushes the same schema over the 4 KiB envelope limit.
        let ids = Identities::new([1; 32]);
        let reference = ids
            .reference(IdentityKind::Session, None, "secret")
            .unwrap();
        let mut context = LogContext::new();
        for kind in [
            IdentityKind::Service,
            IdentityKind::Workspace,
            IdentityKind::Session,
            IdentityKind::RuntimeOwner,
            IdentityKind::Operation,
            IdentityKind::Request,
            IdentityKind::RpcRequest,
        ] {
            context = context.with_reference(kind, reference.clone());
        }
        context = context.with_generation(u64::MAX).with_observation(
            reference,
            u64::MAX,
            EventSource::Supervisor,
        );
        assert!(
            render(
                &LARGE,
                &fields,
                &context,
                1,
                "run-0-1-00000000000000000000000000000000",
                0,
                ProcessRole::Client,
            )
            .is_none()
        );
    }
}
