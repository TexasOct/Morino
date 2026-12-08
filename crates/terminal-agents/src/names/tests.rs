use std::io::Write as _;

use octarium_domain::workspace::TerminalAgentKind;
use serde_json::json;

use super::*;
use crate::adapter::adapter;

fn line(value: serde_json::Value) -> Vec<u8> {
    format!("{value}\n").into_bytes()
}

fn poll(watch: &mut Watch, kind: TerminalAgentKind, session: &str) -> Name {
    watch.next = Instant::now();
    watch.poll(adapter(kind), session)
}

#[test]
fn codex_metadata_uses_an_explicit_database_without_inventing_an_index_path() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("custom-state.sqlite");
    let connection = rusqlite::Connection::open(&database).unwrap();
    connection.execute_batch(
        "CREATE TABLE threads(id TEXT PRIMARY KEY, title TEXT NOT NULL, name TEXT);\n         INSERT INTO threads VALUES('s1','Native configured title',NULL);",
    ).unwrap();
    let mut watch = Watch::from_source(Source {
        index: None,
        metadata: Some(database),
    });
    if unsafe { libc::geteuid() } == 0 {
        // The production reader deliberately declines privileged SQLite opens.
        assert_eq!(poll(&mut watch, TerminalAgentKind::Codex, "s1"), None);
        assert!(!directory.path().join("session_index.jsonl").exists());
        return;
    }
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("Native configured title".into())),
    );
    connection
        .execute(
            "UPDATE threads SET name='Configured rename' WHERE id='s1'",
            [],
        )
        .unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("Configured rename".into())),
    );
    assert!(!directory.path().join("session_index.jsonl").exists());
    assert!(!directory.path().join("state_5.sqlite").exists());
}

#[test]
fn claude_sidecar_name_is_visible_before_transcript_creation_and_tracks_rename() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    let sidecar = directory.path().join("s1/custom-title.json");
    fs::create_dir(sidecar.parent().unwrap()).unwrap();
    fs::write(&sidecar, r#"{"customTitle":" Sidecar native name "}"#).unwrap();
    let mut watch = Watch::new(path.clone());
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Sidecar native name".into()))
    );
    fs::write(&sidecar, r#"{"customTitle":"Idle rename"}"#).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Idle rename".into()))
    );
    fs::write(
        &path,
        line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Native generated name"})),
    )
    .unwrap();
    fs::write(&sidecar, r#"{"customTitle":""}"#).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Native generated name".into()))
    );
    fs::remove_file(&sidecar).unwrap();
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    fs::write(&sidecar, r#"{"customTitle":"Foreign directory"}"#).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "../s1"),
        None
    );
}

#[test]
fn a_replaced_transcript_does_not_inherit_the_previous_hook_name() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    fs::write(
        &path,
        line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"})),
    )
    .unwrap();
    let mut watch = Watch::new(path.clone());
    watch.seed(Some("Receipt for old inode".into()));
    let replacement = directory.path().join("replacement.jsonl");
    fs::write(
        &replacement,
        line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Replacement automatic title"})),
    )
    .unwrap();
    fs::rename(replacement, &path).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Replacement automatic title".into()))
    );
}

#[test]
fn replacing_a_seeded_transcript_without_a_name_clears_the_previous_title() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    fs::write(
        &path,
        line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"})),
    )
    .unwrap();
    let mut watch = Watch::new(path.clone());
    watch.seed(Some("Receipt for old inode".into()));
    let replacement = directory.path().join("replacement.jsonl");
    fs::write(
        &replacement,
        line(json!({"type":"user","sessionId":"s1","message":{"content":[{"type":"tool_result","content":"not a label"}]}})),
    )
    .unwrap();
    fs::rename(replacement, &path).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(None)
    );
}

#[test]
fn hook_checkpoints_keep_native_fallback_provenance() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    for fallback in [
        json!({"type":"ai-title","sessionId":"s1","aiTitle":"Native fallback"}),
        json!({"type":"summary","sessionId":"s1","summary":"Native fallback"}),
        json!({"type":"last-prompt","sessionId":"s1","lastPrompt":"Native fallback"}),
        json!({"type":"user","sessionId":"s1","message":{"content":"Native fallback"}}),
    ] {
        for receipt in [Some("Hook name".into()), None] {
            let mut history = line(fallback.clone());
            history.extend(line(
                json!({"type":"custom-title","sessionId":"s1","customTitle":"Old explicit"}),
            ));
            fs::write(&path, history).unwrap();
            let mut watch = Watch::new(path.clone());
            watch.seed(receipt.clone());
            assert_eq!(
                poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
                receipt.is_none().then(|| Some("Native fallback".into())),
                "fallback {fallback}, receipt {receipt:?}"
            );
            let mut records =
                line(json!({"type":"custom-title","sessionId":"s1","customTitle":""}));
            records.extend(line(
                json!({"type":"user","sessionId":"s1","message":{"content":"Later user text"}}),
            ));
            fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&records)
                .unwrap();
            assert_eq!(
                poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
                receipt.is_some().then(|| Some("Native fallback".into())),
                "fallback {fallback}, receipt {receipt:?}"
            );
        }
    }
}

#[test]
fn hook_checkpoint_does_not_hide_a_new_rename_or_republish_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    let historical = line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"}));
    for seed in [Some("Current".into()), None] {
        fs::write(&path, &historical).unwrap();
        let mut watch = Watch::new(path.clone());
        watch.seed(seed);
        assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
        // Reusing an old value is still a new authoritative rename.
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&historical)
            .unwrap();
        assert_eq!(
            poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
            Some(Some("Old".into()))
        );
    }
    fs::remove_file(&path).unwrap();
    let mut watch = Watch::new(path.clone());
    watch.seed(Some("Startup".into()));
    fs::write(&path, &historical).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Old".into()))
    );
}

#[test]
fn hook_checkpoint_is_receipt_time_eof_not_a_later_scan_boundary() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    let mut bytes = line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"}));
    let filler = line(json!({"type":"user","message":{"content":"x".repeat(1000)}}));
    while bytes.len() < READ_LIMIT as usize * 2 {
        bytes.extend_from_slice(&filler);
    }
    fs::write(&path, bytes).unwrap();
    let mut watch = Watch::new(path.clone());
    watch.seed(Some("Hook name".into()));
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&line(
            json!({"type":"custom-title","sessionId":"s1","customTitle":"After checkpoint"}),
        ))
        .unwrap();
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("After checkpoint".into()))
    );
}

#[test]
fn a_hook_clear_does_not_resurrect_an_old_explicit_title() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    fs::write(
        &path,
        line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Old"})),
    )
    .unwrap();
    let mut watch = Watch::new(path.clone());
    watch.seed(None);
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&line(
            json!({"type":"ai-title","sessionId":"s1","aiTitle":"New automatic"}),
        ))
        .unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("New automatic".into()))
    );
}

#[test]
fn native_explicit_clear_and_index_fallback_keep_source_precedence() {
    let index = Some(Some("Stale index rename".into()));
    let mut native = CurrentName {
        explicit: None,
        automatic: Some("Native default".into()),
        use_index_automatic: false,
    };
    assert_eq!(
        native.display_name(&None, &None).as_deref(),
        Some("Native default")
    );
    assert_eq!(
        native.display_name(&index, &None).as_deref(),
        Some("Stale index rename")
    );
    native.explicit = Some(Some("Current native rename".into()));
    assert_eq!(
        native.display_name(&index, &None).as_deref(),
        Some("Current native rename")
    );
    native.explicit = Some(None);
    assert_eq!(
        native.display_name(&index, &None).as_deref(),
        Some("Native default")
    );
    native.automatic = None;
    assert_eq!(native.display_name(&index, &None), None);
}

#[test]
fn names_are_bounded_plain_text_not_terminal_control_sequences() {
    assert_eq!(clean(" \x1b\n会话\r\t "), Some("会话".into()));
    assert_eq!(clean(" \n\t"), None);
    assert_eq!(clean(&"界".repeat(300)).unwrap().chars().count(), 256);
}

#[test]
fn claude_preserves_explicit_names_across_windows_and_honors_a_clear() {
    let reader = adapter(TerminalAgentKind::ClaudeCode);
    let mut cache = Cache::default();
    let mut bytes = line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Automatic"}));
    bytes.extend(line(
        json!({"type":"custom-title","sessionId":"s1","customTitle":"My task"}),
    ));
    bytes.extend(line(
        json!({"type":"custom-title","sessionId":"other","customTitle":"Foreign"}),
    ));
    assert_eq!(
        reader.session_name(&bytes, "s1", &mut cache),
        Some(Some("My task".into()))
    );
    assert_eq!(
        reader.session_name(
            &line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"New automatic"})),
            "s1",
            &mut cache
        ),
        Some(Some("My task".into()))
    );
    assert_eq!(
        reader.session_name(
            &line(json!({"type":"custom-title","sessionId":"s1","customTitle":""})),
            "s1",
            &mut cache
        ),
        Some(Some("New automatic".into()))
    );
    assert_eq!(
        reader.session_name(
            &line(json!({"type":"ai-title","sessionId":"s1","aiTitle":""})),
            "s1",
            &mut cache
        ),
        Some(None)
    );
    let mut fresh = Cache::default();
    assert_eq!(
        reader.session_name(
            &line(
                json!({"type":"user","sessionId":"s1","message":{"content":"Native default label"}})
            ),
            "s1",
            &mut fresh
        ),
        Some(Some("Native default label".into()))
    );
}

#[test]
fn codex_uses_latest_matching_index_record_including_an_empty_name() {
    let reader = adapter(TerminalAgentKind::Codex);
    let mut cache = Cache::default();
    let mut bytes = line(json!({"id":"s1","thread_name":"Before","updated_at":"later"}));
    bytes.extend(line(
        json!({"id":"s1","thread_name":"After","updated_at":"earlier"}),
    ));
    bytes.extend(line(json!({"id":"foreign","thread_name":"Foreign"})));
    assert_eq!(
        reader.session_name(&bytes, "s1", &mut cache),
        Some(Some("After".into()))
    );
    bytes.extend(line(json!({"id":"s1","thread_name":""})));
    assert_eq!(reader.session_name(&bytes, "s1", &mut cache), Some(None));
    assert_eq!(reader.session_name(&bytes, "missing", &mut cache), None);
}

#[test]
fn watch_scans_in_bounded_ticks_and_follows_idle_renames_without_hooks() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    let mut bytes = line(json!({"type":"custom-title","sessionId":"s1","customTitle":"Original"}));
    let filler = line(json!({"type":"user","message":{"content":"x".repeat(1000)}}));
    while bytes.len() < READ_LIMIT as usize * 2 {
        bytes.extend_from_slice(&filler);
    }
    bytes.extend(line(
        json!({"type":"ai-title","sessionId":"s1","aiTitle":"Not the rename"}),
    ));
    bytes.extend(line(
        json!({"type":"custom-title","sessionId":"s1","customTitle":"Current"}),
    ));
    fs::write(&path, &bytes).unwrap();
    let mut watch = Watch::new(path.clone());
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    assert!(watch.offset <= READ_LIMIT);
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Current".into()))
    );
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&line(
        json!({"type":"custom-title","sessionId":"s1","customTitle":"Renamed while idle"}),
    ))
    .unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Renamed while idle".into()))
    );
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
}

#[test]
fn an_explicit_clear_waits_for_the_current_automatic_title_at_eof() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    let sidecar = directory.path().join("s1/custom-title.json");
    fs::create_dir(sidecar.parent().unwrap()).unwrap();
    fs::write(sidecar, r#"{"customTitle":""}"#).unwrap();
    let mut bytes = line(json!({"type":"ai-title","sessionId":"s1","aiTitle":"Historical"}));
    let filler = line(json!({"type":"user","message":{"content":"x".repeat(1000)}}));
    while bytes.len() < READ_LIMIT as usize * 2 {
        bytes.extend_from_slice(&filler);
    }
    bytes.extend(line(
        json!({"type":"ai-title","sessionId":"s1","aiTitle":"Current"}),
    ));
    fs::write(&path, bytes).unwrap();
    let mut watch = Watch::new(path);
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"),
        Some(Some("Current".into()))
    );
}

#[test]
fn watch_reloads_a_growing_in_place_rewrite() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session_index.jsonl");
    fs::write(&path, line(json!({"id":"s1","thread_name":"Before"}))).unwrap();
    let mut watch = Watch::new(path.clone());
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("Before".into()))
    );
    let mut replacement = line(json!({"id":"s1","thread_name":"After a rewrite"}));
    replacement.extend(line(json!({"id":"foreign","thread_name":"Padding"})));
    fs::write(&path, replacement).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("After a rewrite".into()))
    );
    fs::write(&path, line(json!({"id":"s1","thread_name":"Short"}))).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("Short".into()))
    );
}

#[test]
fn watch_rejects_non_regular_descriptors_without_waiting_for_a_writer() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("not-a-transcript");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let mut watch = Watch::new(path);
    assert_eq!(poll(&mut watch, TerminalAgentKind::ClaudeCode, "s1"), None);
    assert_eq!(watch.offset, 0);
}

#[test]
fn watch_handles_split_records_oversize_lines_and_file_replacement() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("session_index.jsonl");
    fs::write(&path, b"{\"id\":\"s1\",\"thread_name\":\"Incomplete").unwrap();
    let mut watch = Watch::new(path.clone());
    assert_eq!(poll(&mut watch, TerminalAgentKind::Codex, "s1"), None);
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"\"}\n").unwrap();
    file.write_all(&line(
        json!({"id":"s1","thread_name":"x".repeat(LINE_LIMIT)}),
    ))
    .unwrap();
    file.write_all(&line(json!({"id":"foreign","thread_name":"Foreign"})))
        .unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("Incomplete".into()))
    );
    fs::remove_file(&path).unwrap();
    assert_eq!(poll(&mut watch, TerminalAgentKind::Codex, "s1"), None);
    fs::write(&path, line(json!({"id":"s1","thread_name":"Replacement"}))).unwrap();
    assert_eq!(
        poll(&mut watch, TerminalAgentKind::Codex, "s1"),
        Some(Some("Replacement".into()))
    );
}
