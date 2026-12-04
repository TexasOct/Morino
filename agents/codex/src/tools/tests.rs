use super::*;
mod structures;

#[test]
fn image_generation_uses_explicit_status_without_fetching_paths_or_guessing_future_statuses() {
    let mut item = json!({"id":"image","type":"imageGeneration","status":"in_progress","inputImages":[],"transparentBackground":true});
    assert_eq!(presentation(&item).state, Some(ActivityState::Running));
    assert!(messages(&item, "image", None).is_none());
    item["status"] = json!("completed");
    item["fileId"] = json!("attachment-id");
    item["savedPath"] = json!("/remote/not-host-readable.png");
    let result = messages(&item, "image", None).unwrap();
    assert_eq!(result[1].state, Some(ActivityState::Succeeded));
    assert!(result[1].blocks.is_empty());
    assert!(
        result[1]
            .coverage
            .additional()
            .iter()
            .any(|raw| raw.value()["fileId"] == "attachment-id")
    );
    item["status"] = json!("failed");
    assert_eq!(
        messages(&item, "image", None).unwrap()[1].state,
        Some(ActivityState::Failed)
    );
    item["status"] = json!("future-terminal");
    assert!(validate_terminal(&item).is_err());
    assert!(messages(&item, "image", None).is_none());
    // Native sleep completion does not prove elapsed time or success.
    assert!(facts(&json!({"type":"sleep","durationMs":2000})).is_none());
}

#[test]
fn command_exit_code_dynamic_images_and_web_actions_are_not_lost() {
    let command = json!({"type":"commandExecution","command":"false","cwd":"/fixture","status":"completed","exitCode":1,"aggregatedOutput":"denied"});
    assert!(facts(&command).unwrap().3);
    let messages = messages(&json!({"type":"dynamicToolCall","tool":"image","arguments":{},"status":"completed","success":true,"contentItems":[{"type":"inputText","text":"image"},{"type":"inputImage","imageUrl":"data:image/png;base64,aW1hZ2U="}]}), "tool", None).unwrap();
    assert_eq!(messages[1].blocks[0], ContentBlock::Text("image".into()));
    assert!(
        matches!(&messages[1].blocks[1], ContentBlock::Image { mime_type: Some(mime), data: Some(data) } if mime=="image/png" && data=="aW1hZ2U=")
    );
    let (_, args, result, _) = facts(&json!({"type":"webSearch","query":"","action":{"type":"findInPage","url":"https://example.test","pattern":"needle"}})).unwrap();
    assert_eq!(args["action"]["pattern"], "needle");
    assert_eq!(
        result["content"],
        json!([]),
        "absent results are not the string null"
    );
}

#[test]
fn remote_images_and_unknown_tool_content_remain_evidence_without_fetching() {
    for value in [
        json!({"type":"inputImage","imageUrl":"https://example.test/private"}),
        json!({"type":"future","data":"opaque"}),
    ] {
        assert_eq!(
            crate::content::block(&value),
            ContentBlock::Unknown(value.into())
        );
    }
}

#[test]
fn native_command_actions_preserve_categories_targets_and_mixed_commands() {
    let actions = [
        (
            json!({"type":"read","name":"guide","path":"/repo/guide.md","command":"cat /repo/guide.md"}),
            ToolCategory::Read,
        ),
        (
            json!({"type":"listFiles","path":"/repo","command":"ls /repo"}),
            ToolCategory::Read,
        ),
        (
            json!({"type":"search","query":"needle","path":"/repo","command":"rg needle /repo"}),
            ToolCategory::Search,
        ),
    ];
    for (action, category) in &actions {
        let item = json!({"type":"commandExecution","command":"actual shell input","commandActions":[action]});
        let facts = presentation(&item);
        assert_eq!(facts.category, *category);
        assert_eq!(facts.target.as_deref(), action["path"].as_str());
        assert!(facts.preview.contains(action["command"].as_str().unwrap()));
        assert_eq!(facts.command.as_deref(), Some("actual shell input"));
        assert_eq!(facts.state, None);
    }
    let mixed = json!({"type":"commandExecution","command":"actual mixed input","commandActions":[actions[0].0, actions[2].0, {"type":"unknown","command":"custom-op"}]});
    let facts = presentation(&mixed);
    assert_eq!(facts.category, ToolCategory::Execute);
    for detail in ["guide", "needle", "custom-op"] {
        assert!(facts.preview.contains(detail));
    }
    assert_eq!(facts.command.as_deref(), Some("actual mixed input"));
    assert_eq!(facts.state, None);
    for action in [
        json!({"type":"listFiles","command":"ls"}),
        json!({"type":"search","command":"rg"}),
    ] {
        assert!(
            presentation(
                &json!({"type":"commandExecution","command":"real","commandActions":[action]})
            )
            .target
            .is_none()
        );
    }
}

#[test]
fn generic_tools_retain_owner_and_nested_argument_preview() {
    for (kind, owner_key) in [("mcpToolCall", "server"), ("dynamicToolCall", "namespace")] {
        let mut item = json!({"type":kind,"tool":"lookup","arguments":{"request":{"query":"needle"}},"status":"inProgress"});
        item[owner_key] = json!("docs");
        assert_eq!(facts(&item).unwrap().0, "docs.lookup");
        let presentation = presentation(&item);
        assert_eq!(presentation.target.as_deref(), Some("docs"));
        assert!(presentation.preview.contains("needle"));
        assert!(presentation.preview.contains("request"));
        assert_eq!(presentation.category, ToolCategory::Generic);
        assert!(presentation.command.is_none());
    }
}
