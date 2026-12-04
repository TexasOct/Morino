use super::*;

#[test]
fn represented_tool_output_has_only_residual_source_and_file_targets_are_explicit() {
    let item = json!({"id":"cmd","type":"commandExecution","command":"printf fixture","cwd":"/fixture","status":"completed","aggregatedOutput":"fixture","exitCode":0,"durationMs":12,"future":{"keep":true}});
    let messages = messages(&item, "scoped", None).unwrap();
    assert_eq!(messages[1].plain_text(), "fixture");
    assert_eq!(
        messages[1].coverage.additional(),
        &[json!({"future":{"keep":true}})]
    );
    assert_eq!(messages[1].raw, item);
    let (_, args, _, _) = facts(&json!({"type":"fileChange","status":"completed","changes":[{"path":"a.rs","diff":"+a","kind":{"type":"add"}},{"path":"b.rs","diff":"+b","kind":{"type":"update","movePath":null}}]})).unwrap();
    assert_eq!(args["paths"], json!(["a.rs", "b.rs"]));
}

#[test]
fn nested_tool_metadata_remains_inspectable_without_repeating_text() {
    let item = json!({"id":"mcp","type":"mcpToolCall","server":"fixture","tool":"read","arguments":{},"status":"completed",
        "result":{"content":[{"type":"text","text":"represented","customContent":{"keep":1}}],"structuredContent":{"keep":2},"_meta":{"keep":3}},
        "error":{"message":"observed error","code":7,"data":{"keep":4}}});
    let output = messages(&item, "scoped", None).unwrap();
    let residual = output[1].coverage.additional()[0].value();
    assert_eq!(residual["result"]["structuredContent"], json!({"keep":2}));
    assert_eq!(residual["result"]["_meta"], json!({"keep":3}));
    assert_eq!(
        residual["result"]["content"][0],
        json!({"customContent":{"keep":1}})
    );
    assert_eq!(residual["error"]["code"], 7);
    assert_eq!(residual["error"]["data"], json!({"keep":4}));
    assert!(
        !serde_json::to_string(residual.as_ref())
            .unwrap()
            .contains("represented")
    );
    let dynamic = json!({"id":"dynamic","type":"dynamicToolCall","tool":"read","arguments":{},"status":"completed","success":true,
        "contentItems":[{"type":"inputText","text":"body","customContent":{"keep":5}}]});
    let output = messages(&dynamic, "scoped", None).unwrap();
    assert_eq!(
        output[1].coverage.additional()[0].value()["contentItems"][0],
        json!({"customContent":{"keep":5}})
    );
}

#[test]
fn output_only_native_items_never_invent_a_tool_call_or_fetch_external_content() {
    let item = json!({"id":"result","type":"functionCallOutput","name":"exec_command","namespace":"functions","output":[{"type":"input_text","text":"observed"},{"type":"input_image","image_url":"data:image/png;base64,aW1n"},{"type":"input_image","file_id":"file-opaque"}],"future":true});
    let messages = messages(&item, "not-a-native-call-id", None).unwrap();
    assert_eq!(messages.len(), 1);
    let result = &messages[0];
    assert_eq!(result.role, MessageRole::ToolResult);
    assert_eq!(result.tool_name.as_deref(), Some("functions.exec_command"));
    assert_eq!(result.state, Some(ActivityState::Succeeded));
    assert_eq!(
        result.result_presentation.as_ref().unwrap().state,
        Some(ActivityState::Succeeded)
    );
    assert!(
        result.tool_call_id.is_none(),
        "item id does not prove a native tool-call join"
    );
    assert_eq!(result.blocks[0], ContentBlock::Text("observed".into()));
    assert!(
        matches!(&result.blocks[1], ContentBlock::Image { data: Some(data), .. } if data == "aW1n")
    );
    assert_eq!(
        result.blocks[2],
        ContentBlock::Unknown(item["output"][2].clone().into())
    );
    assert!(started(&item, "scoped").is_none());
    assert!(ended(&item, "scoped", None).is_none());
    assert_eq!(result.coverage.additional(), &[json!({"future":true})]);
}
