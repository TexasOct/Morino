//! Exact-emission verification for fresh wire suites. No production logging seam.
use octarium_logging::{self as logging, LogContext};

use super::*;

pub(super) fn verify_wire_capture(
    records: &[Value],
    emissions: &[(&'static str, LogContext, logging::EmitOutcome)],
    versions: Option<(&str, &str)>,
    oversized: bool,
    health: &Value,
) -> bool {
    check_health(health);
    if let Some((_, context, _)) = emissions.first() {
        for (_, other, _) in emissions {
            assert_eq!(
                serde_json::to_value(other).unwrap(),
                serde_json::to_value(context).unwrap(),
                "one producer context per route"
            );
        }
    }
    for record in records {
        assert_eq!(record["schema_version"], 1);
        assert!(serde_json::to_vec(record).unwrap().len() <= 4096);
    }
    let mut lost = false;
    for (event, context, outcome) in emissions {
        // One required event per route; context mismatch is a bad record, not missing.
        let present: Vec<_> = records.iter().filter(|r| r["event"] == *event).collect();
        assert!(present.len() <= 1, "duplicate required record");
        for record in &present {
            assert_eq!(record["context"], serde_json::to_value(context).unwrap());
            check_fields(record, versions, oversized);
        }
        match outcome {
            logging::EmitOutcome::Submitted => {
                assert_eq!(present.len(), 1, "submitted missing")
            }
            logging::EmitOutcome::NotAccepted | logging::EmitOutcome::Contended => {
                assert!(present.is_empty());
                lost = true;
            }
            other => panic!("not retryable: {other:?}"),
        }
    }
    !lost
}
fn check_fields(record: &Value, versions: Option<(&str, &str)>, oversized: bool) {
    let fields = &record["fields"];
    assert_eq!(
        record["level"],
        if record["event"] == "runtime.process.spawned" {
            "INFO"
        } else {
            "WARN"
        }
    );
    assert_eq!(
        record["target"],
        if record["event"] == "runtime.process.spawned" {
            "octarium::runtime"
        } else {
            "octarium::runtime::wire"
        }
    );
    assert!(fields.is_object());
    let allowed = if record["event"] == "runtime.process.spawned" {
        &["child_pid", "launch_source", "node_version", "pi_version"][..]
    } else {
        &["count", "kind", "size_bytes", "size_lower_bound_bytes"][..]
    };
    assert!(
        fields
            .as_object()
            .unwrap()
            .keys()
            .all(|field| allowed.contains(&field.as_str()))
    );
    match record["event"].as_str().unwrap() {
        "runtime.process.spawned" => {
            assert!(fields["child_pid"].as_u64().is_some_and(|pid| pid > 0));
            assert_eq!(
                fields["launch_source"],
                if versions.is_some() {
                    "shared_runtime"
                } else {
                    "explicit_executable"
                }
            );
            for (name, value) in [
                ("node_version", versions.map(|v| v.0)),
                ("pi_version", versions.map(|v| v.1)),
            ] {
                if let Some(value) = value.filter(|v| logging::is_valid_version(v)) {
                    assert_eq!(fields[name], value);
                } else {
                    assert!(fields.get(name).is_none());
                }
            }
        }
        "runtime.protocol.invalid" => {
            assert_eq!(fields["count"], 1);
            assert_eq!(
                fields["kind"],
                if oversized { "oversized" } else { "malformed" }
            );
            if oversized {
                assert_eq!(fields["size_lower_bound_bytes"], 16777217);
            } else {
                assert_eq!(fields["size_bytes"], b"\xffPRIVATE_FRAME".len());
            }
        }
        _ => panic!("unexpected required event"),
    }
}
pub(super) fn check_health(health: &Value) {
    assert_eq!(health["closed"], true);
    for key in ["invalid_fields", "invalid_events", "oversized_records"] {
        assert_eq!(health[key], 0, "{key}");
    }
    for key in ["manifest_failed", "file_start_failed"] {
        assert_eq!(health[key], false);
    }
    for sink in ["files_text", "files_json"] {
        let state = &health[sink];
        assert!(matches!(
            state["status"].as_str(),
            Some("healthy" | "closed")
        ));
        assert_eq!(state["failure"], "none");
        for key in [
            "write_failed",
            "write_indeterminate",
            "abandoned",
            "pending",
            "in_flight",
        ] {
            assert_eq!(state[key], 0);
        }
        assert_eq!(state["accepted"], state["written"]);
    }
}
#[test]
fn exact_capture_verifier_validates_present_before_loss_and_rejects_nonadmission() {
    let healthy = serde_json::json!({"closed":true,"invalid_fields":0,"invalid_events":0,"oversized_records":0,"manifest_failed":false,"file_start_failed":false,"files_text":{"status":"closed","failure":"none","accepted":1,"written":1,"write_failed":0,"write_indeterminate":0,"abandoned":0,"pending":0,"in_flight":0},"files_json":{"status":"closed","failure":"none","accepted":1,"written":1,"write_failed":0,"write_indeterminate":0,"abandoned":0,"pending":0,"in_flight":0}});
    let context = LogContext::new();
    let record = serde_json::json!({"schema_version":1,"level":"WARN","target":"octarium::runtime::wire","event":"runtime.protocol.invalid","context":context,"fields":{"count":1,"kind":"malformed","size_bytes":b"\xffPRIVATE_FRAME".len()}});
    let emissions = vec![
        (
            "runtime.protocol.invalid",
            context.clone(),
            logging::EmitOutcome::Submitted,
        ),
        (
            "runtime.process.spawned",
            context.clone(),
            logging::EmitOutcome::NotAccepted,
        ),
    ];
    assert!(!verify_wire_capture(
        std::slice::from_ref(&record),
        &emissions,
        None,
        false,
        &healthy
    ));
    for (key, value) in [
        ("count", serde_json::json!(2)),
        ("kind", serde_json::json!("oversized")),
        ("size_bytes", serde_json::json!(999)),
    ] {
        let mut bad = record.clone();
        bad["fields"][key] = value;
        assert!(
            std::panic::catch_unwind(|| verify_wire_capture(
                &[bad],
                &emissions,
                None,
                false,
                &healthy
            ))
            .is_err()
        );
    }
    let mut bad = record.clone();
    bad["context"] = serde_json::json!({"operation_id":"wrong"});
    assert!(
        std::panic::catch_unwind(|| verify_wire_capture(&[bad], &emissions, None, false, &healthy))
            .is_err()
    );
    assert!(
        std::panic::catch_unwind(|| verify_wire_capture(&[], &emissions, None, false, &healthy))
            .is_err()
    );
    for outcome in [
        logging::EmitOutcome::Filtered,
        logging::EmitOutcome::Suppressed,
        logging::EmitOutcome::InvalidSchema,
        logging::EmitOutcome::Oversized,
        logging::EmitOutcome::Closed,
        logging::EmitOutcome::MissingScope,
    ] {
        let invalid = vec![("runtime.process.spawned", context.clone(), outcome)];
        assert!(
            std::panic::catch_unwind(|| verify_wire_capture(&[], &invalid, None, false, &healthy))
                .is_err()
        );
    }
    for key in ["invalid_fields", "invalid_events", "oversized_records"] {
        let mut bad = healthy.clone();
        bad[key] = 1.into();
        assert!(
            std::panic::catch_unwind(|| verify_wire_capture(
                std::slice::from_ref(&record),
                &emissions,
                None,
                false,
                &bad
            ))
            .is_err()
        );
    }
    for key in ["write_failed", "write_indeterminate", "abandoned"] {
        let mut bad = healthy.clone();
        bad["files_json"][key] = 1.into();
        assert!(
            std::panic::catch_unwind(|| verify_wire_capture(
                std::slice::from_ref(&record),
                &emissions,
                None,
                false,
                &bad
            ))
            .is_err()
        );
    }
}
