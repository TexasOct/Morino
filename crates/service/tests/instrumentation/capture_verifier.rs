//! Read-only admission verification for actual Backend capture fixtures.
use serde_json::Value;
pub(super) fn final_health(health: &Value) {
    for key in ["invalid_fields", "invalid_events", "oversized_records"] {
        assert_eq!(health[key], 0, "{key}");
    }
    assert_eq!(health["closed"], true, "final shutdown health");
    for key in ["manifest_failed", "file_start_failed"] {
        assert_eq!(health[key], false, "{key}");
    }
    for sink in ["files_text", "files_json"] {
        let state = &health[sink];
        assert!(
            matches!(state["status"].as_str(), Some("healthy" | "closed")),
            "{sink}: {state}"
        );
        assert_eq!(state["failure"], "none");
        for key in [
            "write_failed",
            "write_indeterminate",
            "abandoned",
            "pending",
            "in_flight",
        ] {
            assert_eq!(state[key], 0, "{sink}/{key}");
        }
        assert_eq!(state["accepted"], state["written"], "{sink}");
    }
}
pub(super) fn finish(missing: bool, before: &Value, after: &Value) -> bool {
    final_health(after);
    if missing {
        assert_eq!(
            after["filtered"], before["filtered"],
            "filtering is not admission loss"
        );
        assert_eq!(
            after["suppressed"], before["suppressed"],
            "suppression is not admission loss"
        );
        assert!(
            after["control_dropped"].as_u64().unwrap()
                > before["control_dropped"].as_u64().unwrap()
                || after["files_json"]["contention_dropped"].as_u64().unwrap()
                    > before["files_json"]["contention_dropped"].as_u64().unwrap()
                || after["files_json"]["queue_dropped"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(before["files_json"]["queue_dropped"].as_array().unwrap())
                    .any(|(a, b)| a.as_u64().unwrap() > b.as_u64().unwrap()),
            "missing without admission loss"
        );
        false
    } else {
        true
    }
}

pub(super) fn stages(
    records: &[Value],
    expected: &[(Value, &str, &str, &str, &str)],
    before: &Value,
    after: &Value,
) -> bool {
    final_health(after);
    let mut missing = false;
    for record in records {
        assert_eq!(record["schema_version"], 1);
        assert!(serde_json::to_vec(record).unwrap().len() <= 4096);
    }
    for record in records
        .iter()
        .filter(|r| r["event"] == "runtime.event.observed")
    {
        let matching: Vec<_> = expected
            .iter()
            .filter(|(context, stage, _, _, _)| r_same(record, context, stage))
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "unexpected context/stage or duplicate expectation"
        );
        let (_, _, disposition, before, after) = matching[0];
        assert_eq!(record["fields"]["disposition"], *disposition);
        assert_eq!(record["fields"]["before"], *before);
        assert_eq!(record["fields"]["after"], *after);
        assert_eq!(record["fields"].as_object().unwrap().len(), 4);
        assert_eq!(record["level"], "TRACE");
        assert_eq!(record["target"], "octarium::runtime::wire");
    }
    for (context, stage, _, _, _) in expected {
        let count = records
            .iter()
            .filter(|r| r["event"] == "runtime.event.observed" && r_same(r, context, stage))
            .count();
        assert!(count <= 1);
        missing |= count == 0;
    }
    finish(missing, before, after)
}
fn r_same(record: &Value, context: &Value, stage: &str) -> bool {
    record["context"] == *context && record["fields"]["stage"] == stage
}

#[test]
fn present_wrong_stage_fields_cannot_retry_with_another_missing_record() {
    let healthy = serde_json::json!({"closed":true,"filtered":0,"suppressed":0,"invalid_fields":0,"invalid_events":0,"oversized_records":0,"manifest_failed":false,"file_start_failed":false,"control_dropped":0,"files_text":{"status":"closed","failure":"none","accepted":0,"written":0,"write_failed":0,"write_indeterminate":0,"abandoned":0,"pending":0,"in_flight":0},"files_json":{"status":"closed","failure":"none","accepted":0,"written":0,"write_failed":0,"write_indeterminate":0,"abandoned":0,"pending":0,"in_flight":0,"contention_dropped":0,"queue_dropped":[0,0,0,0,0]}});
    let mut loss = healthy.clone();
    loss["control_dropped"] = 1.into();
    let expected = vec![
        (
            serde_json::json!({"operation_id":"test"}),
            "decoded",
            "received",
            "unknown",
            "unknown",
        ),
        (
            serde_json::json!({"operation_id":"missingB"}),
            "resource",
            "applied",
            "unknown",
            "unknown",
        ),
    ];
    assert!(!stages(&[], &expected, &healthy, &loss));
    assert!(std::panic::catch_unwind(|| stages(&[], &expected, &healthy, &healthy)).is_err());
    let wrong = serde_json::json!({"schema_version":1,"event":"runtime.event.observed","level":"TRACE","target":"octarium::runtime::wire","context":{"operation_id":"test"},"fields":{"stage":"decoded","disposition":"wrong","before":"unknown","after":"unknown"}});
    assert!(std::panic::catch_unwind(|| stages(&[wrong], &expected, &healthy, &loss)).is_err());
    let mut bad = loss;
    bad["files_json"]["write_indeterminate"] = 1.into();
    assert!(std::panic::catch_unwind(|| stages(&[], &expected, &healthy, &bad)).is_err());
}
