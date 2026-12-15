use std::{fs::File, io::Write as _};

use serde_json::json;

use super::*;

fn fixture(body: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let mut file = File::create(&path).unwrap();
    writeln!(
        file,
        "{}\r",
        json!({"type":"session","version":3,"id":"s","cwd":"/workspace"})
    )
    .unwrap();
    file.write_all(body).unwrap();
    (dir, path)
}

fn open(path: &Path) -> Result<SavedHistoryIndex, PageError> {
    SavedHistoryIndex::open(path, &SessionId::new("s"), Path::new("/workspace"))
}

fn ids(page: &HistoryPage) -> Vec<&str> {
    page.entries
        .iter()
        .filter_map(|entry| entry.meta.id.as_deref())
        .collect()
}

#[test]
fn cold_window_preserves_the_exact_visible_suffix_and_opening_facts() {
    use octarium_domain::{ConversationSnapshot, ConversationState, HistoryApplyMode};

    let body = br#"{"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"First question"}}
{"type":"session_info","id":"name","parentId":"root","name":"Saved name"}
{"type":"model_change","id":"model","parentId":"name","provider":"native","modelId":"model-a"}
{"type":"message","id":"earlier","parentId":"model","message":{"role":"assistant","content":"Earlier answer","usage":{"input":41,"cacheRead":9}}}
{"type":"custom","id":"opaque","parentId":"earlier","data":"opaque state"}
{"type":"compaction","id":"compact","parentId":"opaque","summary":"saved summary","firstKeptEntryId":"earlier","tokensBefore":50}
{"type":"message","id":"latest","parentId":"compact","message":{"role":"user","content":"Latest question"}}"#;
    let (_dir, path) = fixture(body);
    let mut index = open(&path).unwrap();
    let native = crate::history::saved::read_saved_history(&path, &SessionId::new("s")).unwrap();
    let window = index
        .read_cold_window(HistoryPageLimits::new(2).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(window.leaf_id, "latest");
    assert_eq!(window.omitted_entries, 5);
    assert_eq!(window.omitted_timeline_items, 3);
    assert_eq!(window.context_tokens_before, Some(50));
    assert_eq!(ids(&window.page), ["compact", "latest"]);
    assert_eq!(window.page.entries, native.batch.entries[5..]);
    assert_eq!(
        index.canonical_message_ids().unwrap().unwrap(),
        ["root", "earlier", "latest"]
    );
    let facts = index.opening_metadata().unwrap();
    assert_eq!(facts.first_message.as_deref(), Some("First question"));
    assert_eq!(facts.name_update, Some(Some("Saved name".into())));
    assert_eq!(facts.selection.as_ref(), Some(&native.selection));

    let mut full = ConversationState::default();
    full.apply_history_batch(native.batch.clone(), HistoryApplyMode::Full);
    let mut tail = ConversationState::default();
    tail.context_tokens = window.context_tokens_before;
    tail.apply_history_batch(
        HistoryBatch {
            entries: window.page.entries,
            ..native.batch
        },
        HistoryApplyMode::Incremental,
    );
    assert_eq!(
        tail.timeline,
        full.timeline[window.omitted_timeline_items..]
    );
    assert_eq!(tail.context_tokens, full.context_tokens);
    assert_eq!(tail.activities, full.activities);
    assert_eq!(tail.leaf_id, full.leaf_id);
    assert_eq!(
        ConversationSnapshot::from(&tail).canonical_branch_messages(),
        None,
        "the suffix alone must not claim complete ancestry"
    );
}

#[test]
fn cold_window_byte_cap_excludes_large_old_bodies_without_losing_their_records() {
    let records = [
        json!({"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"First question"}}),
        json!({"type":"custom","id":"old","parentId":"root","customType":"opaque-test","data":"雪".repeat(512 * 1024)}),
        json!({"type":"message","id":"leaf","parentId":"old","message":{"role":"assistant","content":"Short answer"}}),
    ];
    let body = records
        .iter()
        .map(|record| format!("{record}\n"))
        .collect::<String>();
    let (_dir, path) = fixture(body.as_bytes());
    let mut index = open(&path).unwrap();
    let limits = HistoryPageLimits::default()
        .with_byte_budget(512, 512)
        .unwrap();
    let window = index.read_cold_window(limits).unwrap().unwrap();
    assert_eq!(ids(&window.page), ["leaf"]);
    assert_eq!(window.omitted_entries, 2);
    assert_eq!(window.omitted_timeline_items, 1);
    assert_eq!(window.page.scanned_bytes, records[2].to_string().len() + 1);
    assert_eq!(
        index.canonical_message_ids().unwrap().unwrap(),
        ["root", "leaf"]
    );
    let before = window.page.next_older.as_ref();
    assert!(matches!(
        index.read(before, limits),
        Err(PageError::OversizedEntry)
    ));
    let older = index
        .read(before, HistoryPageLimits::new(1).unwrap())
        .unwrap();
    assert_eq!(ids(&older), ["old"]);
    assert_eq!(&*older.entries[0].meta.raw.value(), &records[1]);
    let explicit = index.read_exact_history(Some("root")).unwrap();
    assert_eq!(explicit.entries[0], older.entries[0]);
    assert_eq!(explicit.entries[1], window.page.entries[0]);
}

#[test]
fn cold_window_refuses_when_an_old_record_needs_stateful_replay() {
    for mut old in [
        json!({"type":"message","message":{"role":"toolResult","toolCallId":"call","toolName":"bash","content":"done","isError":false,"details":{"task":{"id":"t1","status":"completed","command":"ls"}}}}),
        json!({"type":"message","message":{"role":"toolResult","toolCallId":"call","toolName":"subagent","content":"launched","isError":false,"details":{"agentId":"a1","status":"background"}}}),
        json!({"type":"custom_message","customType":"subagent-notification","content":"child ended","details":{"id":"a1","status":"completed"}}),
        json!({"type":"custom_message","customType":"background-task-notification","content":"bg ended","details":{"id":"t1","status":"completed"}}),
        json!({"type":"context_edit","targetId":"old","replacement":"non-null"}),
        json!({"type":"future_record"}),
    ] {
        old["id"] = json!("old");
        old["parentId"] = Value::Null;
        let last = json!({"type":"message","id":"latest","parentId":"old","message":{"role":"user","content":"New question"}});
        let (_dir, path) = fixture(format!("{old}\n{last}\n").as_bytes());
        let mut index = open(&path).unwrap();
        assert!(
            index
                .read_cold_window(HistoryPageLimits::new(1).unwrap())
                .unwrap()
                .is_none(),
            "{old}"
        );
        let all = index.read_exact_history(None).unwrap();
        assert_eq!(&*all.entries[0].meta.raw.value(), &old);
        assert_eq!(all.entries.len(), 2);
    }
}

#[test]
fn explicit_history_materializes_the_pinned_source_without_a_page_cap() {
    let mut body = Vec::new();
    for i in 0..600 {
        let parent = (i != 0).then(|| format!("entry-{}", i - 1));
        let raw = json!({"type":"message", "id":format!("entry-{i}"), "parentId":parent,
            "message":{"role":"user", "content":format!("message {i}")}});
        serde_json::to_writer(&mut body, &raw).unwrap();
        if i != 599 {
            body.extend_from_slice(b"\r\n\n");
        }
    }
    let (_dir, path) = fixture(&body);
    let mut index = open(&path).unwrap();
    let full = super::super::super::saved::read_saved_history(&path, &SessionId::new("s"))
        .unwrap()
        .batch;
    let all = index.read_exact_history(None).unwrap();
    assert_eq!(all, full);
    assert_eq!(all.entries.len(), 600);
    let suffix = index.read_exact_history(Some("entry-10")).unwrap();
    assert_eq!(suffix.entries, full.entries[11..]);
    assert_eq!(suffix.leaf_id.as_deref(), Some("entry-599"));
    let after_leaf = index.read_exact_history(Some("entry-599")).unwrap();
    assert!(after_leaf.entries.is_empty());
    assert_eq!(after_leaf.leaf_id, full.leaf_id);
    assert!(matches!(
        index.read_exact_history(Some("missing")),
        Err(PageError::AnchorNotFound)
    ));
    assert_eq!(
        index
            .read(None, HistoryPageLimits::new(1).unwrap())
            .unwrap()
            .entries[0]
            .meta
            .id
            .as_deref(),
        Some("entry-599")
    );
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(b"\n").unwrap();
    assert!(matches!(
        index.read_exact_history(None),
        Err(PageError::SourceChanged)
    ));
}

#[test]
fn indexed_bookmark_reads_only_its_window_and_preserves_physical_order() {
    let mut body = concat!(
        "{\"type\":\"message\",\"id\":\"root\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"雪\"}}\r\n",
        " \t\r\n",
        "{\"type\":\"message\",\"id\":\"abandoned\",\"parentId\":\"root\",\"message\":{\"role\":\"user\",\"content\":\"old branch\"}}\r\n",
        "{\"type\":\"compaction\",\"id\":\"compact\",\"parentId\":\"root\",\"summary\":\"kept summary\",\"firstKeptEntryId\":\"root\",\"tokensBefore\":17}\r\n",
        // Escaped and duplicate keys must have the same meaning as full JSON parsing.
        "{\"type\":\"message\",\"id\":\"discarded\",\"\\u0069d\":\"bookmark\",\"parentId\":\"compact\",\"message\":{\"role\":\"user\",\"content\":\"anchored\"}}\r\n",
    ).as_bytes().to_vec();
    let bookmark_line = body
        .split_inclusive(|&b| b == b'\n')
        .next_back()
        .unwrap()
        .to_vec();
    let tail = json!({"type":"custom","id":"tail","parentId":"bookmark","data":"x".repeat(2 * 1024 * 1024)});
    serde_json::to_writer(&mut body, &tail).unwrap(); // No trailing newline.
    let (_dir, path) = fixture(&body);
    let mut index = open(&path).unwrap();
    assert_eq!(
        index.canonical_message_ids().unwrap().unwrap(),
        ["root", "bookmark"]
    );

    let limits = HistoryPageLimits::new(2).unwrap();
    let end = index.read(None, limits).unwrap();
    assert_eq!(ids(&end), ["bookmark", "tail"]);
    assert_eq!(&*end.entries[1].meta.raw.value(), &tail);

    let anchored = limits
        .with_byte_budget(bookmark_line.len(), bookmark_line.len())
        .unwrap();
    let bookmark = index.read_through_entry("bookmark", anchored).unwrap();
    assert_eq!(ids(&bookmark), ["bookmark"]);
    assert_eq!(bookmark.scanned_bytes, bookmark_line.len());
    assert_eq!(
        &*bookmark.entries[0].meta.raw.value(),
        &serde_json::from_slice::<Value>(&bookmark_line).unwrap()
    );
    let strict = index.read_bookmark("bookmark", None, anchored).unwrap();
    assert_eq!(strict.entries, bookmark.entries);
    assert_eq!(strict.scanned_bytes, bookmark_line.len());
    assert!(matches!(
        index.read_bookmark("bookmark", Some("root"), limits),
        Err(PageError::AnchorNotFound)
    ));
    assert!(matches!(
        index.read_bookmark("abandoned", Some("bookmark"), limits),
        Err(PageError::AnchorNotFound)
    ));
    let continuation = bookmark.next_older.unwrap();
    let prior = index.read(Some(&continuation), limits).unwrap();
    assert_eq!(ids(&prior), ["abandoned", "compact"]);
    let exclusive = index.read_before_entry("bookmark", limits).unwrap();
    assert_eq!(exclusive.entries, prior.entries);
    assert_eq!(exclusive.scanned_bytes, exclusive.source_bytes);
    assert_eq!(
        prior.entries[1].meta.raw.value()["firstKeptEntryId"],
        "root"
    );
    let root = index.read(prior.next_older.as_ref(), limits).unwrap();
    assert_eq!(ids(&root), ["root"]);
    assert!(root.next_older.is_none());
    assert!(matches!(
        open(&path).unwrap().read(Some(&continuation), limits),
        Err(PageError::ForeignCursor)
    ));
    assert!(matches!(
        index.read_through_entry("discarded", limits),
        Err(PageError::AnchorNotFound)
    ));
    let saved = std::fs::read(path).unwrap();
    let header_end = saved.iter().position(|&b| b == b'\n').unwrap() + 1;
    assert_eq!(&saved[header_end..], &body);
}

#[test]
fn a_larger_budget_can_retry_the_exact_oversized_record() {
    let (_dir, path) = fixture(
        br#"{"type":"label","id":"older","parentId":null}
{"type":"custom","id":"large","parentId":"older","data":"the original bytes must not disappear"}
{"type":"label","id":"newer","parentId":"large"}"#,
    );
    let mut index = open(&path).unwrap();
    let small = HistoryPageLimits::default()
        .with_byte_budget(64, 128)
        .unwrap();
    let tail = index.read(None, small).unwrap();
    assert_eq!(ids(&tail), ["newer"]);
    assert!(matches!(
        index.read(tail.next_older.as_ref(), small),
        Err(PageError::OversizedEntry)
    ));
    let large = HistoryPageLimits::default();
    let older = index.read(tail.next_older.as_ref(), large).unwrap();
    assert_eq!(ids(&older), ["older", "large"]);
    assert!(older.next_older.is_none());
}

#[test]
fn mutation_invalidates_both_the_branch_and_existing_continuations() {
    let (_dir, path) = fixture(b"{\"type\":\"message\",\"id\":\"one\",\"parentId\":null}\n{\"type\":\"message\",\"id\":\"two\",\"parentId\":\"one\"}\n");
    let mut index = open(&path).unwrap();
    let limits = HistoryPageLimits::new(1).unwrap();
    let old = index.read(None, limits).unwrap();
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap(),
        "{}",
        json!({"type":"label","id":"three","parentId":"two"})
    )
    .unwrap();
    assert!(matches!(
        index.read(old.next_older.as_ref(), limits),
        Err(PageError::SourceChanged)
    ));
    assert!(matches!(
        index.read_through_entry("one", limits),
        Err(PageError::SourceChanged)
    ));
    assert!(matches!(
        index.canonical_message_ids(),
        Err(PageError::SourceChanged)
    ));
    assert!(matches!(
        index.opening_metadata(),
        Err(PageError::SourceChanged)
    ));
}

#[test]
fn branch_evidence_matches_full_projection_for_mixed_native_kinds() {
    use octarium_domain::{ConversationSnapshot, ConversationState, HistoryApplyMode};

    for replacement in [json!(null), json!("not a clear")] {
        let records = [
            json!({"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"root"}}),
            json!({"type":"unknown","id":"off-branch","parentId":"root"}),
            json!({"type":"context_edit","id":"clear","parentId":"root","targetId":"root","replacement":replacement}),
            json!({"type":"session_info","id":"name","parentId":"clear","name":42}),
            json!({"type":"branch_summary","id":"leaf","parentId":"name","summary":"saved branch"}),
        ];
        let body = records
            .iter()
            .map(|entry| format!("{entry}\n"))
            .collect::<String>();
        let (_dir, path) = fixture(body.as_bytes());
        let saved = crate::history::saved::read_saved_history(&path, &SessionId::new("s")).unwrap();
        let index = open(&path).unwrap();
        let mut full = ConversationState::default();
        full.apply_history_batch(saved.batch, HistoryApplyMode::Full);
        let expected = replacement.is_null().then_some(vec!["root", "leaf"]);
        let branch = ConversationSnapshot::from(&full).canonical_branch_messages();
        let branch = branch
            .as_ref()
            .map(|ids| ids.iter().map(String::as_str).collect());
        assert_eq!(branch, expected);
        assert_eq!(index.canonical_message_ids().unwrap(), expected);
    }
}

#[test]
fn indexed_opening_keeps_early_title_and_active_selection_without_old_bodies() {
    let (_dir, path) = fixture(br#"{"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"First saved question"}}
{"type":"model_change","id":"model","parentId":"root","provider":"provider","modelId":"marker"}
{"type":"thinking_level_change","id":"think","parentId":"model","thinkingLevel":"high"}
{"type":"model_change","id":"abandoned","parentId":"think","provider":"other","modelId":"wrong-branch"}
{"type":"session_info","id":"name","parentId":"abandoned","name":" Old name "}
{"type":"session_info","id":"clear","parentId":"name","name":"  "}
{"type":"message","id":"answer","parentId":"think","message":{"role":"assistant","provider":"provider","model":"actual"}}
{"type":"message","id":"leaf","parentId":"answer","message":{"role":"assistant","provider":"other","model":"virtual","api":"pi-virtual"}}"#);
    let saved = crate::history::saved::read_saved_history(&path, &SessionId::new("s")).unwrap();
    let mut index = open(&path).unwrap();
    let opening = index.opening_metadata().unwrap();
    assert_eq!(
        opening.first_message.as_deref(),
        Some("First saved question")
    );
    assert_eq!(
        opening.name_update,
        Some(None),
        "name markers follow physical order"
    );
    let selection = opening.selection.as_ref().unwrap();
    assert_eq!(selection, &saved.selection);
    assert!(selection.has_messages);
    assert_eq!(selection.model.as_ref().unwrap().id, "actual");
    assert_eq!(
        selection.preceding_model_change.as_ref().unwrap().id,
        "marker"
    );
    assert_eq!(selection.thinking.as_ref().unwrap().as_str(), "high");
    let page = index
        .read(None, HistoryPageLimits::new(1).unwrap())
        .unwrap();
    assert_eq!(ids(&page), ["leaf"]);
}

#[cfg(unix)]
#[test]
fn replacing_a_native_locator_cannot_reuse_the_open_descriptor_as_current() {
    let body = br#"{"type":"message","id":"root","parentId":null}"#;
    let (dir, path) = fixture(body);
    let locator = dir.path().join("session-link.jsonl");
    std::os::unix::fs::symlink(&path, &locator).unwrap();
    let mut index = open(&locator).unwrap();
    assert_eq!(index.canonical_message_ids().unwrap().unwrap(), ["root"]);
    let (_other_dir, other_path) = fixture(body);
    std::fs::remove_file(&locator).unwrap();
    std::os::unix::fs::symlink(&other_path, &locator).unwrap();
    assert!(matches!(
        index.read(None, HistoryPageLimits::default()),
        Err(PageError::SourceChanged)
    ));
    assert!(matches!(
        index.canonical_message_ids(),
        Err(PageError::SourceChanged)
    ));
}

/// A first prompt longer than the fact budget must not discard an otherwise
/// usable index: bookmark pages keep working and only the window refuses.
#[test]
fn an_oversized_opening_title_keeps_bookmark_pages_and_refuses_only_the_window() {
    let body = |title: String| {
        let mut body = format!(
            "{}\n",
            json!({"type":"message","id":"root","parentId":null,"message":{"role":"user","content": title}})
        );
        for index in 1..200usize {
            body.push_str(&format!(
                "{}\n",
                json!({
                    "type": "message",
                    "id": format!("entry-{index}"),
                    "parentId": if index == 1 { "root".to_owned() } else { format!("entry-{}", index - 1) },
                    "message": {"role": "assistant", "content": format!("reply {index}")}
                })
            ));
        }
        body
    };
    let limits = || HistoryPageLimits::new(8).unwrap();
    let (_dir, path) = fixture(body("short first prompt".into()).as_bytes());
    let mut index = open(&path).unwrap();
    let window = index.read_cold_window(limits()).unwrap().unwrap();
    assert_eq!(window.omitted_entries, 192);
    assert_eq!(
        index.opening_metadata().unwrap().first_message.as_deref(),
        Some("short first prompt")
    );

    let (_dir, path) = fixture(body("x".repeat(80 * 1024)).as_bytes());
    let mut index = open(&path).unwrap();
    // Bookmark pages still come from the index.
    let page = index.read_before_entry("entry-199", limits()).unwrap();
    assert_eq!(
        page.entries
            .last()
            .and_then(|entry| entry.meta.id.as_deref()),
        Some("entry-198")
    );
    assert_eq!(index.canonical_message_ids().unwrap().unwrap().len(), 200);
    // The exact title cannot be published within the fact budget, so the
    // compatibility full read owns this opening.
    assert!(index.read_cold_window(limits()).unwrap().is_none());
    assert!(!index.opening_metadata().unwrap().facts_complete);
}

#[test]
fn exceeding_the_index_budget_does_not_publish_a_partial_view() {
    let (_dir, path) = fixture(b"");
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(file.metadata().unwrap().len() + INDEX_BYTES + 1)
        .unwrap();
    assert!(matches!(open(&path), Err(PageError::ScanLimit)));

    let (_dir, path) = fixture(b"");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    let raw =
        json!({"type":"custom","id":"large","parentId":null,"data":"x".repeat(PAGE_SOURCE_BYTES)});
    serde_json::to_writer(&mut file, &raw).unwrap();
    drop(file);
    assert!(matches!(open(&path), Err(PageError::ScanLimit)));
    let saved = crate::history::saved::read_saved_history(&path, &SessionId::new("s")).unwrap();
    assert_eq!(saved.batch.leaf_id.as_deref(), Some("large"));
}

#[test]
fn ambiguous_identities_are_refused_and_unproven_ancestry_is_not_reported_as_empty() {
    for body in [
        br#"{"type":"message","id":"same","parentId":null}
{"type":"label","id":"same","parentId":null}"#
            .as_slice(),
        br#"{"type":"message","id":"m","parentId":7}"#,
        br#"{"type":"message","id":"m","parentId":null} {"#,
    ] {
        let (_dir, path) = fixture(body);
        assert!(matches!(open(&path), Err(PageError::InvalidRecord)));
    }
    for body in [
        br#"{"type":"message","id":"m","parentId":"missing"}"#.as_slice(),
        br#"{"type":"message","id":"m","parentId":"m"}"#,
        br#"{"type":"future","id":"m","parentId":null}"#,
        b"",
    ] {
        let (_dir, path) = fixture(body);
        assert_eq!(open(&path).unwrap().canonical_message_ids().unwrap(), None);
    }
}

#[test]
fn cold_window_allows_tool_calls_results_compaction_and_matches_full_reducer() {
    use octarium_domain::{ConversationState, HistoryApplyMode, session::history::HistoryBatch};

    let records = [
        json!({"type":"message","id":"e0","parentId":null,"message":{"role":"system","content":"sys","usage":{"input":11,"cacheRead":2}}}),
        json!({"type":"message","id":"e1","parentId":"e0","message":{"role":"user","content":"read main.rs"}}),
        json!({"type":"message","id":"e2","parentId":"e1","message":{"role":"assistant","provider":"p","model":"m","usage":{"input":100,"cacheRead":20},"content":[{"type":"text","text":"reading"},{"type":"toolCall","id":"tc1","name":"read","arguments":{"path":"main.rs"}}]}}),
        json!({"type":"message","id":"e3","parentId":"e2","message":{"role":"toolResult","toolCallId":"tc1","toolName":"read","content":[{"type":"text","text":"fn main() {}"}],"details":{"truncated":false},"isError":false}}),
        json!({"type":"message","id":"e4","parentId":"e3","message":{"role":"user","display":false,"content":"hidden user","usage":{"totalTokens":333}}}),
        json!({"type":"custom","id":"e5","parentId":"e4","customType":"codemode-store","data":{"x":1}}),
        json!({"type":"custom_message","id":"e6","parentId":"e5","customType":"subagent-notify","content":"child note","display":true}),
        json!({"type":"custom_message","id":"e7","parentId":"e6","customType":"subagent-notify","content":"hidden note","display":false}),
        json!({"type":"compaction","id":"e8","parentId":"e7","summary":"compacted earlier turns","firstKeptEntryId":"e6","tokensBefore":999}),
        json!({"type":"compaction","id":"e9","parentId":"e8","summary":"hidden compaction","firstKeptEntryId":"e6","tokensBefore":500,"display":false}),
        json!({"type":"context_edit","id":"e10","parentId":"e9","targetId":"e3","replacement":null}),
        json!({"type":"model_change","id":"e11","parentId":"e10","provider":"p","modelId":"m2"}),
        json!({"type":"thinking_level_change","id":"e12","parentId":"e11","thinkingLevel":"high"}),
        json!({"type":"branch_summary","id":"e13","parentId":"e12","summary":"branched"}),
        json!({"type":"message","id":"e14","parentId":"e13","message":{"role":"user","content":"tail user"}}),
        json!({"type":"message","id":"e15","parentId":"e14","message":{"role":"assistant","provider":"p","model":"m2","content":"tail answer"}}),
    ];
    let body = records
        .iter()
        .map(|entry| format!("{entry}\n"))
        .collect::<String>();
    let (_dir, path) = fixture(body.as_bytes());
    let saved = crate::history::saved::read_saved_history(&path, &SessionId::new("s")).unwrap();
    let mut index = open(&path).unwrap();
    let window = index
        .read_cold_window(HistoryPageLimits::new(2).unwrap())
        .unwrap()
        .expect("tool calls/results/compaction/custom_message should allow cold window");

    assert_eq!(window.omitted_entries, 14);
    assert_eq!(window.context_tokens_before, Some(333));

    let mut full = ConversationState::default();
    full.apply_history_batch(saved.batch, HistoryApplyMode::Full);

    let mut cold = ConversationState::default();
    cold.context_tokens = window.context_tokens_before;
    cold.apply_history_batch(
        HistoryBatch {
            entries: window.page.entries,
            leaf_id: Some(window.leaf_id),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        HistoryApplyMode::Incremental,
    );

    assert_eq!(
        window.omitted_timeline_items + cold.timeline.len(),
        full.timeline.len()
    );
    assert_eq!(
        cold.timeline,
        full.timeline[window.omitted_timeline_items..]
    );
    assert_eq!(cold.context_tokens, full.context_tokens);
    assert_eq!(cold.activities, full.activities);
}

#[test]
fn indexed_pages_certify_known_native_links_and_exclude_unknown_records() {
    use octarium_agent_protocol::{HistoryIndexLimits, HistoryOpenLimits};

    let records = [
        json!({"type":"message","id":"e0","parentId":null,"message":{"role":"user","content":"hi"}}),
        json!({"type":"future","id":"u1","parentId":"e0","raw":true}),
        json!({"type":"usage","id":"e1","parentId":"e0"}),
        json!({"type":"message","id":"e2","parentId":"e1","message":{"role":"assistant","provider":"p","model":"m","content":"ok"}}),
    ];
    let body = records
        .iter()
        .map(|entry| format!("{entry}\n"))
        .collect::<String>();
    let (_dir, path) = fixture(body.as_bytes());
    let expected = SessionId::new("s");
    let workspace = Path::new("/workspace");

    let mut indexed = super::super::port::open_index(
        &path,
        &expected,
        workspace,
        HistoryIndexLimits::new(INDEX_BYTES, INDEX_RECORDS).unwrap(),
        None,
    )
    .unwrap();
    let page = indexed
        .read_bookmark("e2", None, HistoryPageLimits::default())
        .unwrap();
    let continuity = page
        .continuity
        .as_ref()
        .expect("indexed Pi pages certify native links");
    let certified_ids: Vec<_> = page
        .entries
        .iter()
        .enumerate()
        .filter(|(idx, _)| continuity.is_certified(*idx))
        .map(|(_, entry)| entry.meta.id.as_deref().unwrap())
        .collect();
    assert_eq!(certified_ids, ["e0", "e1", "e2"]);

    let mut regular = super::super::port::open(
        &path,
        &expected,
        workspace,
        HistoryOpenLimits::new(64 * 1024).unwrap(),
        None,
    )
    .unwrap();
    let page = regular.read(None, HistoryPageLimits::default()).unwrap();
    let continuity = page.continuity.as_ref().expect("reverse page evidence");
    let certified_ids: Vec<_> = page
        .entries
        .iter()
        .enumerate()
        .filter(|(idx, _)| continuity.is_certified(*idx))
        .map(|(_, entry)| entry.meta.id.as_deref().unwrap())
        .collect();
    assert_eq!(certified_ids, ["e0", "e1", "e2"]);
}
