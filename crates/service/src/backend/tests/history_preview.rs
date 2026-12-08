use sha2::{Digest, Sha256};

use super::*;

#[derive(Debug, PartialEq, Eq)]
struct FileState {
    directory: bool,
    readonly: bool,
    bytes: Vec<u8>,
}

fn file_tree(root: &Path) -> std::collections::BTreeMap<PathBuf, FileState> {
    fn visit(
        root: &Path,
        directory: &Path,
        files: &mut std::collections::BTreeMap<PathBuf, FileState>,
    ) {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            assert!(!metadata.file_type().is_symlink());
            files.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                FileState {
                    directory: metadata.is_dir(),
                    readonly: metadata.permissions().readonly(),
                    bytes: if metadata.is_file() {
                        fs::read(&path).unwrap()
                    } else {
                        Vec::new()
                    },
                },
            );
            if metadata.is_dir() {
                visit(root, &path, files);
            }
        }
    }
    let mut files = std::collections::BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn assert_no_native_effects(h: &Harness) {
    let adapter = h.worker.state.services.runtime.test_runtime();
    let runtime = adapter.lock().unwrap();
    assert_eq!(runtime.start_calls, 0);
    assert!(runtime.stop_calls.is_empty());
    assert!(runtime.running.is_empty());
    let trace = h.trace.lock().unwrap();
    assert_eq!(trace.start_calls, 0);
    assert!(trace.starts.is_empty());
    assert!(trace.commands.is_empty());
    assert!(trace.extension_responses.is_empty());
}

fn join_captured_jobs(h: &Harness) -> usize {
    let batch = std::mem::take(&mut *h.jobs.lock().unwrap());
    let count = batch.len();
    for job in batch {
        std::thread::spawn(job).join().unwrap();
    }
    count
}

fn finish_preview(h: &mut Harness, query: &octarium_api::RequestHandle<QueryResult>) {
    h.worker.inner.run_once();
    assert!(matches!(query.try_poll().unwrap(), RequestPoll::Pending));
    assert!(
        join_captured_jobs(h) > 0,
        "admitted preview must own an executor job"
    );
    h.worker.inner.pump();
}

fn retire_fixture(h: &mut Harness) {
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    join_captured_jobs(h);
    h.worker.inner.pump();
    assert!(h.worker.inner.finish_retirement().unwrap());
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn saved_preview_uses_public_query_without_canonical_session() {
    let mut h = harness();
    let key = h.session_key("preview-雪");
    let (source, bytes) = h.saved_fixture(&key.session.0);
    let raw: Vec<serde_json::Value> = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let metadata = fs::metadata(&source).unwrap();
    let tree = file_tree(h._dir.path());
    let catalog = h.worker.state.services.catalog.clone();
    let before = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert!(before.snapshot.sessions.is_empty());
    let query = h
        .backend
        .query(Query::PreviewSessionHistory {
            session: key.clone(),
            source: source.clone(),
        })
        .unwrap();
    finish_preview(&mut h, &query);
    let actual = query.try_poll().unwrap();
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPreview(preview))) = actual else {
        panic!("preview did not complete: {actual:?}");
    };
    assert_eq!(preview.session, key);
    assert_eq!(preview.source.path, source.canonicalize().unwrap());
    assert_eq!(preview.source.recorded_cwd, h.project_root);
    assert_eq!(preview.source.format_version, 3);
    assert_eq!(preview.source.fingerprint.size, bytes.len() as u64);
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    assert_eq!(preview.source.fingerprint.content_digest, digest);
    assert_eq!(
        preview.source.fingerprint.modified_nanos,
        metadata.modified().ok().and_then(|time| {
            time.duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|duration| duration.as_nanos())
        }),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        assert_eq!(
            preview.source.fingerprint.identity,
            Some((metadata.dev(), metadata.ino())),
        );
    }
    assert_eq!(
        preview
            .history
            .entries
            .iter()
            .map(|entry| &entry.meta.raw)
            .collect::<Vec<_>>(),
        raw[1..].iter().collect::<Vec<_>>(),
    );
    assert_eq!(preview.history.leaf_id.as_deref(), Some("tail"));
    assert_eq!(
        preview.recorded.model,
        Some(octarium_api::commands::ModelChoice {
            provider: "p".into(),
            id: "a".into()
        }),
    );
    assert_eq!(
        preview.recorded.thinking,
        Some(octarium_api::commands::ThinkingChoice("high".into())),
    );
    assert!(preview.recorded.has_messages);
    assert!(preview.recorded.preceding_model_change.is_none());
    use octarium_domain::session::conversation::{
        MarkerKind, TimelineItem, TimelineMarker, TimelineSource, UnknownTimelineItem,
    };
    let marker = |id: &str, kind, title: &str, detail: &str, index: usize| {
        TimelineItem::Marker(TimelineMarker {
            id: id.into(),
            kind,
            title: title.into(),
            detail: Some(detail.into()),
            state: None,
            raw: Some(raw[index].clone()),
            source: TimelineSource::History,
        })
    };
    assert_eq!(
        preview.conversation.timeline,
        vec![
            marker(
                "model:model",
                MarkerKind::ModelChange,
                "Model changed",
                "p / a",
                1
            ),
            marker(
                "thinking:thinking",
                MarkerKind::ThinkingLevelChange,
                "Thinking level changed",
                "low",
                2
            ),
            TimelineItem::HistoryMessage({
                let mut message = crate::pi::protocol::normalize_message(
                    serde_json::json!({"role":"user", "content":"First exact message\nnext line"}),
                );
                message.source_entry_id = Some("user".into());
                message
            }),
            marker(
                "discarded:model",
                MarkerKind::ModelChange,
                "Model changed",
                "p / b",
                4
            ),
            TimelineItem::Unknown(UnknownTimelineItem {
                source_entry_id: Some("future".into()),
                label: "Unknown entry: future-kind".into(),
                raw: raw[7].clone(),
                source: TimelineSource::History,
            }),
            marker(
                "tail:thinking",
                MarkerKind::ThinkingLevelChange,
                "Thinking level changed",
                "high",
                8
            ),
        ]
    );
    assert_eq!(preview.conversation.leaf_id.as_deref(), Some("tail"));
    // A Unicode session identity is valid history. The separately bounded saved
    // observer index rejects this owner spelling without discarding the history.
    assert!(preview.observation.snapshot.is_none());
    assert_eq!(
        preview.observation.history_error.as_deref(),
        Some("Observer history could not be restored.")
    );
    assert_eq!(
        preview.conversation.subagent_observation.history_error,
        preview.observation.history_error
    );
    let repeated = query.try_poll().unwrap();
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPreview(repeated))) = repeated else {
        panic!("original preview was not retained");
    };
    assert!(Arc::ptr_eq(&preview, &repeated));
    let receipt = h
        .backend
        .query(Query::RequestOutcome {
            request: query.id().clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let actual = receipt.try_poll().unwrap();
    assert!(
        matches!(
            actual,
            RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
                octarium_api::requests::RetainedOutcome::TransientCompleted,
            )))
        ),
        "{actual:?}"
    );
    let weak = Arc::downgrade(&preview);
    drop(preview);
    drop(repeated);
    drop(query);
    assert!(
        weak.upgrade().is_none(),
        "service still owns the preview body"
    );
    assert_eq!(fs::read(&source).unwrap(), bytes);
    assert!(h.worker.state.sessions.is_empty());
    assert!(h.worker.state.sessions.opening.sessions.is_empty());
    for payload in [
        Query::Session {
            session: key.clone(),
        },
        Query::History {
            session: key,
            since: None,
        },
    ] {
        let read = h.backend.query(payload).unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(read.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotOpen && error.detail == "session is not open")
        );
    }
    let after = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert!(after.snapshot.sessions.is_empty());
    assert_eq!(after.snapshot.cursor, before.snapshot.cursor);
    assert!(matches!(
        before.subscription.try_poll().unwrap(),
        octarium_api::SubscriptionPoll::Empty
    ));
    assert_eq!(h.worker.state.services.catalog.sessions, catalog.sessions);
    assert_eq!(
        h.worker.state.services.catalog.active_order,
        catalog.active_order
    );
    assert_eq!(h.worker.state.services.catalog.archived, catalog.archived);
    assert_eq!(h.worker.state.services.catalog.selected, catalog.selected);
    assert_eq!(file_tree(h._dir.path()), tree);
    assert_no_native_effects(&h);
    retire_fixture(&mut h);
    assert_eq!(file_tree(h._dir.path()), tree);
    assert_no_native_effects(&h);
    let root = h._dir.path().to_path_buf();
    drop(h);
    assert!(!root.exists());
}

#[test]
fn preview_header_refusals_are_typed_and_leave_source_unchanged() {
    for (version, code, detail) in [
        (
            None,
            ErrorCode::Unsupported,
            "read-only history requires version 3 or later",
        ),
        (
            Some(serde_json::json!(2)),
            ErrorCode::Unsupported,
            "read-only history requires version 3 or later",
        ),
        (
            Some(serde_json::json!("3")),
            ErrorCode::ReadFailed,
            "invalid history format version",
        ),
        (
            Some(serde_json::json!(3.5)),
            ErrorCode::ReadFailed,
            "invalid history format version",
        ),
        (
            Some(serde_json::Value::Null),
            ErrorCode::ReadFailed,
            "invalid history format version",
        ),
        (
            Some(serde_json::json!(true)),
            ErrorCode::ReadFailed,
            "invalid history format version",
        ),
        (
            Some(serde_json::json!(4294967296u64)),
            ErrorCode::ReadFailed,
            "history format version is out of range",
        ),
    ] {
        let mut h = harness();
        let key = h.session_key("preview-invalid");
        let (source, _) = h.saved_fixture(&key.session.0);
        let mut header =
            serde_json::json!({"type":"session", "id":key.session.0, "cwd":h.project_root});
        if let Some(version) = version {
            header["version"] = version;
        }
        let bytes = format!("{header}\n").into_bytes();
        fs::write(&source, &bytes).unwrap();
        let tree = file_tree(h._dir.path());
        let query = h
            .backend
            .query(Query::PreviewSessionHistory {
                session: key,
                source: source.clone(),
            })
            .unwrap();
        finish_preview(&mut h, &query);
        let actual = query.try_poll().unwrap();
        assert!(
            matches!(&actual, RequestPoll::Ready(Err(error)) if error.code == code && error.detail == detail),
            "unexpected preview result: {actual:?}"
        );
        assert_eq!(fs::read(source).unwrap(), bytes);
        assert!(h.worker.state.sessions.is_empty());
        retire_fixture(&mut h);
        assert_no_native_effects(&h);
        assert_eq!(file_tree(h._dir.path()), tree);
    }
}

#[test]
fn preview_reader_policy_is_lazy_and_dropped_observation_never_replays_it() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let message = "isolated preview reader refused 🦀\nsecond exact line";
    let policy = crate::sessions::service::HistoryPreviewPolicy::new(
        64 * 1024 * 1024,
        Arc::new(move |path, session, bytes| {
            captured
                .lock()
                .unwrap()
                .push((path.to_path_buf(), session.clone(), bytes.to_vec()));
            Err(message.into())
        }),
    );
    assert!(calls.lock().unwrap().is_empty());
    let mut h = harness_with_preview_policy(None, None, Some(policy));
    assert!(calls.lock().unwrap().is_empty());
    assert_no_native_effects(&h);
    let key = h.session_key("preview-reader");
    let (source, bytes) = h.saved_fixture(&key.session.0);
    let tree = file_tree(h._dir.path());
    let query = h
        .backend
        .query(Query::PreviewSessionHistory {
            session: key.clone(),
            source: source.clone(),
        })
        .unwrap();
    let id = query.id().clone();
    assert!(calls.lock().unwrap().is_empty());
    h.worker.inner.run_once();
    assert!(matches!(query.try_poll().unwrap(), RequestPoll::Pending));
    assert!(calls.lock().unwrap().is_empty());
    drop(query);
    assert!(join_captured_jobs(&h) > 0);
    h.worker.inner.pump();
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(source.canonicalize().unwrap(), key.session, bytes)],
    );
    let expected = octarium_api::BackendError::new(ErrorCode::ReadFailed, message);
    for _ in 0..2 {
        let observer = h.backend.snapshot_subscribe(vec![], None).unwrap();
        assert!(observer.snapshot.sessions.is_empty());
        drop(observer);
        let receipt = h
            .backend
            .query(Query::RequestOutcome {
                request: id.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let actual = receipt.try_poll().unwrap();
        let RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::Query(Err(error)),
        ))) = actual
        else {
            panic!("missing original refusal: {actual:?}");
        };
        assert_eq!(error, expected);
        assert_eq!(calls.lock().unwrap().len(), 1);
    }
    assert!(h.worker.state.sessions.is_empty());
    assert!(h.worker.state.sessions.opening.sessions.is_empty());
    assert_eq!(file_tree(h._dir.path()), tree);
    retire_fixture(&mut h);
    assert_no_native_effects(&h);
    assert_eq!(file_tree(h._dir.path()), tree);
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn preview_cancel_before_execution_retains_the_original_terminal_without_jobs() {
    let mut h = harness();
    let key = h.session_key("preview-cancelled");
    let (source, _) = h.saved_fixture(&key.session.0);
    let tree = file_tree(h._dir.path());
    let query = h
        .backend
        .query(Query::PreviewSessionHistory {
            session: key,
            source,
        })
        .unwrap();
    let id = query.id().clone();
    assert_eq!(
        h.backend.cancel(&id).unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    let expected =
        octarium_api::BackendError::new(ErrorCode::Cancelled, "cancelled before execution");
    let actual = query.try_poll().unwrap();
    let RequestPoll::Ready(Err(error)) = actual else {
        panic!("cancellation did not win: {actual:?}");
    };
    assert_eq!(error, expected);
    h.worker.inner.run_once();
    assert!(h.jobs.lock().unwrap().is_empty());
    let receipt = h
        .backend
        .query(Query::RequestOutcome { request: id })
        .unwrap();
    h.worker.inner.run_once();
    let actual = receipt.try_poll().unwrap();
    let RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
        octarium_api::requests::RetainedOutcome::Query(Err(error)),
    ))) = actual
    else {
        panic!("retained cancellation disagrees: {actual:?}");
    };
    assert_eq!(error, expected);
    assert!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .sessions
            .is_empty()
    );
    assert!(h.worker.state.sessions.is_empty());
    assert!(h.worker.state.sessions.opening.sessions.is_empty());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(file_tree(h._dir.path()), tree);
    assert_no_native_effects(&h);
    retire_fixture(&mut h);
    assert_eq!(file_tree(h._dir.path()), tree);
}

#[test]
fn preview_scope_source_and_budget_refusals_precede_the_reader() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Clone, Copy)]
    enum Refusal {
        Backend,
        Workspace,
        OutsideRoot,
        HeaderId,
        HeaderType,
        MissingCwd,
        ForeignCwd,
        Budget,
    }
    for (case, code, deferred) in [
        (Refusal::Backend, ErrorCode::WrongBackend, false),
        (Refusal::Workspace, ErrorCode::WrongBackend, false),
        (Refusal::OutsideRoot, ErrorCode::Denied, true),
        (Refusal::HeaderId, ErrorCode::ReadFailed, true),
        (Refusal::HeaderType, ErrorCode::ReadFailed, true),
        (Refusal::MissingCwd, ErrorCode::ReadFailed, true),
        (Refusal::ForeignCwd, ErrorCode::Denied, true),
        (Refusal::Budget, ErrorCode::Oversized, true),
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let captured = Arc::clone(&calls);
        let limit = if matches!(case, Refusal::Budget) {
            64
        } else {
            64 * 1024 * 1024
        };
        let policy = crate::sessions::service::HistoryPreviewPolicy::new(
            limit,
            Arc::new(move |_, _, _| {
                captured.fetch_add(1, Ordering::SeqCst);
                Err("reader must not run for this refusal".into())
            }),
        );
        let mut h = harness_with_preview_policy(None, None, Some(policy));
        let mut key = h.session_key("preview-boundary");
        let (mut source, _) = h.saved_fixture(&key.session.0);
        let mut header = serde_json::json!({
            "type":"session", "id":key.session.0, "version":3, "cwd":h.project_root,
        });
        match case {
            Refusal::Backend => {
                key.workspace.backend = BackendId::parse("another-backend").unwrap()
            }
            Refusal::Workspace => {
                let snapshot = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
                let project = snapshot
                    .registry
                    .workspaces
                    .iter()
                    .find(|workspace| workspace.id == h.workspace.workspace)
                    .unwrap()
                    .project_id
                    .clone();
                let foreign = WorkspaceId::parse("ws-preview-other").unwrap();
                let registration = h
                    .backend
                    .command(Command::RegisterWorkspace {
                        definition: WorkspaceDefinition {
                            id: foreign.clone(),
                            project_id: project,
                            checkout: None,
                            name: "Other".into(),
                            session_ids: vec![],
                        },
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    registration.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
                assert!(
                    h.backend
                        .snapshot_subscribe(vec![], None)
                        .unwrap()
                        .snapshot
                        .registry
                        .workspaces
                        .iter()
                        .any(|workspace| workspace.id == foreign)
                );
                key.workspace.workspace = foreign;
            }
            Refusal::OutsideRoot => source = h.project_root.join("outside-session-root.jsonl"),
            Refusal::HeaderId => header["id"] = serde_json::json!("another-session"),
            Refusal::HeaderType => header["type"] = serde_json::json!("message"),
            Refusal::MissingCwd => {
                header.as_object_mut().unwrap().remove("cwd");
            }
            Refusal::ForeignCwd => {
                let foreign = h._dir.path().join("other-project");
                fs::create_dir(&foreign).unwrap();
                header["cwd"] = serde_json::json!(foreign);
            }
            Refusal::Budget => {}
        }
        fs::write(&source, format!("{header}\n")).unwrap();
        let source_size = fs::metadata(&source).unwrap().len();
        if matches!(case, Refusal::Budget) {
            assert!(source_size > limit);
        }
        let tree = file_tree(h._dir.path());
        let before = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let query = h
            .backend
            .query(Query::PreviewSessionHistory {
                session: key,
                source,
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        if deferred {
            finish_preview(&mut h, &query);
        } else {
            h.worker.inner.run_once();
            assert!(h.jobs.lock().unwrap().is_empty());
        }
        let actual = query.try_poll().unwrap();
        let RequestPoll::Ready(Err(error)) = actual else {
            panic!("expected typed refusal: {actual:?}");
        };
        assert_eq!(error.code, code);
        if matches!(case, Refusal::Workspace) {
            assert_eq!(error.detail, "session belongs to another workspace scope");
        }
        if matches!(case, Refusal::Budget) {
            assert_eq!(
                error.limit.as_deref(),
                Some(&octarium_api::error::LimitExceeded {
                    actual: source_size,
                    limit,
                    unit: octarium_api::error::LimitUnit::Bytes,
                })
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let receipt = h
            .backend
            .query(Query::RequestOutcome {
                request: query.id().clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let actual = receipt.try_poll().unwrap();
        assert!(
            matches!(actual, RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::Query(Err(retained)),
        ))) if retained == error)
        );
        let after = h.backend.snapshot_subscribe(vec![], None).unwrap();
        assert!(after.snapshot.sessions.is_empty());
        assert_eq!(after.snapshot.cursor, before.snapshot.cursor);
        assert!(h.worker.state.sessions.is_empty());
        assert!(h.worker.state.sessions.opening.sessions.is_empty());
        assert_eq!(file_tree(h._dir.path()), tree);
        retire_fixture(&mut h);
        assert_no_native_effects(&h);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(file_tree(h._dir.path()), tree);
    }
}

#[test]
fn default_history_preview_budget_accepts_more_than_the_text_preview_limit() {
    assert_eq!(
        crate::sessions::service::HistoryPreviewPolicy::default().max_bytes,
        64 * 1024 * 1024
    );
    let mut h = harness();
    let key = h.session_key("preview-large");
    let (source, _) = h.saved_fixture(&key.session.0);
    let text = format!("{}\nexact final line 🦀", "雪".repeat(400_000));
    let message = serde_json::json!({"role":"user", "content":text});
    let entry = serde_json::json!({
        "type":"message", "id":"large-user", "parentId":null,
        "timestamp":"2025-01-01T00:00:00.000Z", "message":message,
    });
    let bytes = format!(
        "{}\n{}\n",
        serde_json::json!({
            "type":"session", "id":key.session.0, "version":3, "cwd":h.project_root,
        }),
        entry
    )
    .into_bytes();
    assert!(bytes.len() as u64 > octarium_domain::files::MAX_PREVIEW_BYTES);
    fs::write(&source, &bytes).unwrap();
    let tree = file_tree(h._dir.path());
    let query = h
        .backend
        .query(Query::PreviewSessionHistory {
            session: key,
            source: source.clone(),
        })
        .unwrap();
    finish_preview(&mut h, &query);
    let actual = query.try_poll().unwrap();
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPreview(preview))) = actual else {
        panic!("independent history budget refused valid large history: {actual:?}");
    };
    assert_eq!(preview.history.entries.len(), 1);
    assert_eq!(preview.history.entries[0].meta.raw, entry);
    assert_eq!(preview.history.leaf_id.as_deref(), Some("large-user"));
    assert_eq!(
        preview.conversation.timeline,
        vec![
            octarium_domain::session::conversation::TimelineItem::HistoryMessage({
                let mut message = crate::pi::protocol::normalize_message(message);
                message.source_entry_id = Some("large-user".into());
                message
            },),
        ]
    );
    assert!(preview.recorded.has_messages);
    assert_eq!(preview.source.fingerprint.size, bytes.len() as u64);
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    assert_eq!(preview.source.fingerprint.content_digest, digest);
    assert!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .sessions
            .is_empty()
    );
    assert!(h.worker.state.sessions.is_empty());
    assert!(h.worker.state.sessions.opening.sessions.is_empty());
    assert_eq!(fs::read(source).unwrap(), bytes);
    assert_eq!(file_tree(h._dir.path()), tree);
    retire_fixture(&mut h);
    assert_no_native_effects(&h);
    assert_eq!(file_tree(h._dir.path()), tree);
}

#[test]
fn captured_decoder_policy_owns_body_failures_after_catalog_source_validation() {
    let policy = crate::sessions::service::HistoryPreviewPolicy::new(
        64 * 1024 * 1024,
        Arc::new(|_, _, bytes| {
            assert!(bytes.ends_with(b"malformed body\n"));
            Err("injected decoder body refusal".into())
        }),
    );
    let mut h = harness_with_preview_policy(None, None, Some(policy));
    let key = h.session_key("decoder-policy-body");
    let (source, mut bytes) = h.saved_fixture(&key.session.0);
    bytes.extend_from_slice(b"malformed body\n");
    fs::write(&source, &bytes).unwrap();
    let query = h
        .backend
        .query(Query::PreviewSessionHistory {
            session: key,
            source: source.clone(),
        })
        .unwrap();
    finish_preview(&mut h, &query);
    assert!(
        matches!(query.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::ReadFailed && error.detail == "injected decoder body refusal")
    );
    assert_eq!(fs::read(source).unwrap(), bytes);
    assert_no_native_effects(&h);
}
