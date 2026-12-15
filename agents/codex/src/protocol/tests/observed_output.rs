use super::*;

fn record() -> Value {
    json!({"turnId":"saved","item":{"id":"patch","type":"fileChange","status":"completed","changes":[{"path":"fixture","diff":"+terminal"}]},"completedAtMs":1})
}
fn output(p: &Projection) -> Vec<ContentBlock> {
    let history = p.history(None).unwrap();
    let SessionEntryKind::Message(message) = &history.entries[1].kind else {
        panic!("result missing")
    };
    message.blocks.clone()
}

#[test]
fn public_history_cannot_inject_adapter_owned_output() {
    let native = record();
    let mut injected = native.clone();
    injected[OBSERVED_FILE_OUTPUT] = json!({"threadId":"thread","text":"not a live observation"});
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"saved","status":"completed"}))
        .unwrap();
    p.hydrate_saved_record(&injected, None).unwrap();
    assert_eq!(output(&p), vec![ContentBlock::Text("+terminal".into())]);
    assert_eq!(p.records, vec![native]);
    assert!(p.records[0].get(OBSERVED_FILE_OUTPUT).is_none());
}

#[test]
fn completion_capacity_refusal_keeps_active_output_for_an_exact_retry() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"patch","type":"fileChange","status":"inProgress","changes":[]}})).unwrap();
    p.notification(
        "item/fileChange/outputDelta",
        &json!({"threadId":"thread","turnId":"turn","itemId":"patch","delta":"retained output"}),
    )
    .unwrap();
    let item = json!({"id":"patch","type":"fileChange","status":"completed","changes":[{"path":"fixture","diff":"+terminal"}]});
    let native_record = json!({"turnId":"turn","item":item});
    // The native item alone fits, but its retained observation does not.
    p.history_bytes = MAX_HISTORY - serde_json::to_vec(&native_record).unwrap().len();
    let before = (
        p.items.clone(),
        p.tool_progress.clone(),
        p.active_bytes,
        p.history_bytes,
    );
    let completion = json!({"threadId":"thread","turnId":"turn","item":item});
    assert_eq!(
        p.notification("item/completed", &completion).unwrap_err(),
        "Codex observed history capacity exceeded"
    );
    assert_eq!(
        (
            p.items.clone(),
            p.tool_progress.clone(),
            p.active_bytes,
            p.history_bytes
        ),
        before
    );
    assert!(p.records.is_empty());
    assert!(p.history(None).unwrap().entries.is_empty());
    p.history_bytes = 0;
    let events = p.notification("item/completed", &completion).unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolEnd { result, .. }
        if result["content"][0]["text"] == "retained output"))
    );
    assert_eq!(p.active_bytes, 0);
    assert!(p.items.is_empty());
    assert!(p.tool_progress.is_empty());
    assert_eq!(p.records.len(), 1);
}

#[test]
fn observed_output_is_bounded_and_never_substitutes_for_native_completion() {
    for observation in [
        json!({"threadId":"foreign","text":"not ours"}),
        json!({"threadId":"thread","text":3}),
        json!({"threadId":"thread","text":"x".repeat(MAX_FRAME + 1)}),
    ] {
        let mut native = record();
        native[OBSERVED_FILE_OUTPUT] = observation;
        let mut p = projection();
        assert!(p.commit(&native).is_err());
        assert!(p.records.is_empty());
        assert!(p.history(None).unwrap().entries.is_empty());
        assert_eq!(p.history_bytes, 0);
    }
    let mut native = record();
    native["item"]["status"] = json!("inProgress");
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"saved","status":"completed"}))
        .unwrap();
    assert!(p.hydrate_saved_record(&native, None).is_err());
    assert!(p.history(None).unwrap().entries.is_empty());
}

#[test]
fn completion_capacity_refusal_keeps_pending_file_output_for_exact_retry() {
    let mut p = projection();
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":"turn","status":"inProgress"}}),
    )
    .unwrap();
    p.notification(
        "item/fileChange/outputDelta",
        &json!({
            "threadId":"thread",
            "turnId":"turn",
            "itemId":"patch",
            "delta":"pending output"
        }),
    )
    .unwrap();
    let item = json!({
        "id":"patch",
        "type":"fileChange",
        "status":"completed",
        "changes":[{"path":"fixture","diff":"+terminal"}]
    });
    let native_record = json!({"turnId":"turn","item":item});
    p.history_bytes = MAX_HISTORY - serde_json::to_vec(&native_record).unwrap().len();
    let before_active = p.active_bytes;
    let completion = json!({"threadId":"thread","turnId":"turn","item":item});
    assert_eq!(
        p.notification("item/completed", &completion).unwrap_err(),
        "Codex observed history capacity exceeded"
    );
    assert_eq!(p.pending_tool_progress_count, 1);
    assert_eq!(p.active_bytes, before_active);
    assert!(p.records.is_empty());
    assert!(p.history(None).unwrap().entries.is_empty());

    p.history_bytes = 0;
    let events = p.notification("item/completed", &completion).unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::ToolEnd { result, .. }
            if result["content"][0]["text"] == "pending output"
    )));
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.pending_tool_progress_count, 0);
    assert_eq!(p.records.len(), 1);
}
