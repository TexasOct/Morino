use octarium_codex::CodexCatalog;
use serde_json::{Value, json};

use super::*;

fn item_id(item: &str, projection: usize) -> String {
    json!(["native-thread", "turn-1", item, projection]).to_string()
}

#[test]
fn history_pages_join_native_batches_and_reset_after_source_change() {
    let (root, _, _, _) = host("history-pages");
    let workspace = root.path().canonicalize().unwrap();
    let catalog = CodexCatalog::new(CodexConfig::new(workspace.join("codex fixture")));
    let thread = SessionId::new("native-thread");
    let native = NativeSessionIdentity::new(
        thread,
        NativeSessionRef::opaque(
            "codex-app-server",
            json!([workspace, "native-thread"]).to_string(),
        ),
    )
    .with_authority(workspace.clone());
    let path = workspace.join("native-fixture-history.json");
    let mut history: Vec<_> = (0..70)
        .map(|n| {
            json!({"turnId":"turn-1", "completedAtMs":1,
        "item":{"type":"agentMessage","id":format!("answer-{n}"),"text":format!("Answer {n}")}})
        })
        .collect();
    history[38] = json!({"turnId":"turn-1", "completedAtMs":1, "item":{
        "type":"commandExecution","id":"command","command":"printf done","status":"completed","exitCode":0,"aggregatedOutput":"done"}});
    let original = json!({"history":history,"turnCount":1}).to_string();
    std::fs::write(&path, &original).unwrap();
    let mut source = catalog
        .open_history_pages(&workspace, &native, HistoryOpenLimits::default())
        .unwrap();
    let limit = HistoryPageLimits::new(32).unwrap();
    let strict = limit.with_byte_budget(512 * 1024, 2 * 1024 * 1024).unwrap();
    let bounded = source.read(None, strict).unwrap();
    assert_eq!(bounded.entries.len(), 32);
    assert!(bounded.continuity.is_some());
    let tiny = limit.with_byte_budget(1, 2 * 1024 * 1024).unwrap();
    assert!(matches!(
        source.read(None, tiny),
        Err(HistoryPageError::OversizedEntry)
    ));
    let deep_target = item_id("answer-5", 0);
    let bookmark = source.read_bookmark(&deep_target, None, strict).unwrap();
    assert_eq!(
        bookmark.entries.last().unwrap().meta.id.as_deref(),
        Some(deep_target.as_str())
    );
    assert!(bookmark.continuity.is_some());
    let tail = source.read(None, limit).unwrap();
    assert_eq!(tail.entries.len(), 32);
    assert!(tail.continuity.is_some());
    assert_eq!(
        tail.entries.first().unwrap().meta.id,
        Some(item_id("command", 1))
    );
    assert_eq!(
        tail.entries.last().unwrap().meta.id,
        Some(item_id("answer-69", 0))
    );
    let cursor = tail.next_older.as_ref().unwrap();
    let older = source.read(Some(cursor), limit).unwrap();
    let result = older.entries.last().unwrap();
    assert_eq!(result.meta.id, Some(item_id("command", 0)));
    assert_eq!(tail.entries[0].meta.parent_id, result.meta.id);
    assert_eq!(
        source.read(Some(cursor), limit).unwrap().entries,
        older.entries
    );
    let anchor = item_id("answer-40", 0);
    let anchored = source.read_tail_before(&anchor, limit).unwrap();
    assert_eq!(
        anchored.entries.last().unwrap().meta.id,
        Some(item_id("answer-39", 0))
    );
    let first = source.read(older.next_older.as_ref(), limit).unwrap();
    assert_eq!(
        older.entries[0].meta.parent_id,
        first.entries.last().unwrap().meta.id
    );
    assert!(first.entries.first().unwrap().meta.parent_id.is_none());
    assert!(first.next_older.is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let requests = std::fs::read_to_string(workspace.join("catalog-requests.jsonl")).unwrap();
    assert!(
        requests
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .all(|frame| matches!(
                frame["method"].as_str(),
                Some("initialize" | "initialized" | "thread/read" | "thread/items/list")
            ))
    );

    // The metadata RPC has the same timestamp and the recent native batch is
    // unchanged; a rewrite in older history must still invalidate the cursor.
    let rewritten = original.replace("Answer 2\"", "Change 2\"");
    assert_ne!(rewritten, original);
    std::fs::write(&path, rewritten).unwrap();
    assert!(matches!(
        source.read(Some(cursor), limit),
        Err(HistoryPageError::ResetRequired)
    ));
}
