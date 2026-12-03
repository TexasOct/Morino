//! Assert the production read-mailbox boundary, not a fabricated effect or a
//! directory-list count that could include watches and initial loads.
use super::*;

#[test]
fn completion_refreshes_only_the_original_parent_once_and_never_a_later_scope() {
    use octarium_ui_files::browser::FilesAction;

    for navigated in [false, true] {
        let (entered, waiting) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let released = Mutex::new(released);
        let executions = Arc::new(AtomicUsize::new(0));
        let count = executions.clone();
        let peer = files_peer(Arc::default(), move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let action: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match action.action {
                WireFileCreateAction::Capture {
                    scope,
                    parent_relative,
                } => {
                    assert_eq!(parent_relative, "original");
                    captured(scope)
                }
                WireFileCreateAction::Execute { intent, .. } => {
                    count.fetch_add(1, Ordering::SeqCst);
                    entered.send(()).unwrap();
                    released
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                    receipt(intent)
                }
                _ => panic!("completion must not query or replay the mutation"),
            })
        });
        let mut h = FilesHarness::new();
        h.install(&peer);
        let (mut ui, mut h) = files_ui(h, false);
        run(&mut ui, |state| {
            state.model.update(|model| {
                let path = FilesTreePath::entry("original").unwrap();
                model
                    .files
                    .tree
                    .as_mut()
                    .unwrap()
                    .children
                    .push(TreeProjectionItem {
                        key: TreeProjectionKey::Node(path.clone()),
                        path,
                        name: "original".into(),
                        kind: TreeProjectionKind::Directory,
                        is_symlink: false,
                        expanded: false,
                        children: vec![],
                    });
            });
        });
        ui.press("Toggle directory original");
        ui.press("New file");
        ready(&mut ui, &mut h);
        change(&mut ui, "new.txt");
        submit(&mut ui);
        h.pump();
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        run(&mut ui, move |state| {
            state.model.update(|model| {
                // The active editor is not creation authority or refresh target.
                model.active_file = Some(
                    octarium_domain::workspace::WorkspaceFileId::new("other/place.txt").unwrap(),
                );
                if navigated {
                    model.request += 1;
                    model.files.scope.as_mut().unwrap().request += 1;
                }
            });
        });
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let completed = Rc::new(Cell::new(false));
            let output = completed.clone();
            run(&mut ui, move |state| {
                state.poll_connection();
                let file = state.file_creation.active().get_untracked().unwrap();
                output.set(file.execution().is_some_and(|progress| {
                        progress.finished
                            && matches!(
                                &progress.observation,
                                Some(octarium_api::files::operations::FileCreateObservation::Record { record })
                                    if matches!(record.status, octarium_api::files::operations::FileOperationStatus::Completed { .. })
                            )
                }));
            });
            if completed.get() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "original completion was not retained"
            );
            thread::yield_now();
        }
        if !navigated {
            assert!(ui.texts.values().any(|s| s.contains("durably confirmed")));
        } else {
            assert!(!ui.labels.contains_key("Check original receipt"));
        }
        let intents = h.take_files_intents();
        if navigated {
            assert!(intents.is_empty(), "a later scope must never be refreshed");
            run(&mut ui, |state| {
                state.model.update(|model| {
                    model.request = capture().scope.request;
                    model.files.scope = Some(capture().scope);
                });
            });
        } else {
            assert_eq!(intents.len(), 1);
            assert_eq!(intents[0].scope, capture().scope);
            assert_eq!(
                intents[0].key,
                TreeProjectionKey::Node(FilesTreePath::entry("original").unwrap())
            );
            assert!(matches!(intents[0].action, FilesAction::Refresh));
        }
        for _ in 0..3 {
            run(&mut ui, |state| state.poll_connection());
        }
        assert!(
            h.take_files_intents().is_empty(),
            "refresh is not retried on later polls or return"
        );
        assert_eq!(executions.load(Ordering::SeqCst), 1);
    }
}
