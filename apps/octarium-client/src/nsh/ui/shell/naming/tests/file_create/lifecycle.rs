//! Authority changes must not tear down marked text or the explicit receipt viewer.
use super::*;

#[test]
fn lost_capture_authority_preserves_marked_text_until_native_composition_ends() {
    for replace_target in [false, true] {
        let executes = Arc::new(AtomicUsize::new(0));
        let count = executes.clone();
        let peer = files_peer(Arc::default(), move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let action: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match action.action {
                WireFileCreateAction::Capture { scope, .. } => captured(scope),
                _ => {
                    count.fetch_add(1, Ordering::SeqCst);
                    panic!("IME authority loss never executes or inspects");
                }
            })
        });
        let mut h = FilesHarness::new();
        h.install(&peer);
        let (mut ui, mut h) = files_ui(h, false);
        ui.press("Prepare root");
        ready(&mut ui, &mut h);
        change(&mut ui, "uncommitted.txt");
        composing(&mut ui, true);
        let input = *ui.inputs.keys().next().unwrap();
        run(&mut ui, move |state| {
            let file = state
                .files_window()
                .creation
                .active()
                .get_untracked()
                .unwrap();
            if replace_target {
                state
                    .model
                    .update(|m| m.files.scope.as_mut().unwrap().incarnation += 1);
            }
            // Revocation is the same asynchronous readiness-loss path as expiry;
            // the test never edits clocks or fabricates a completed operation.
            state.model.update(|m| m.connected = false);
            assert!(file.composing.get_untracked());
            state.poll_connection();
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ended = Rc::new(Cell::new(false));
            let output = ended.clone();
            run(&mut ui, move |state| {
                state.poll_connection();
                output.set(
                    !state
                        .files_window()
                        .creation
                        .active()
                        .get_untracked()
                        .unwrap()
                        .ready()
                        .get_untracked(),
                );
            });
            if ended.get() {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(ui.inputs.keys().copied().collect::<Vec<_>>(), vec![input]);
        assert!(
            ui.inputs[&input].editable,
            "marked text keeps the same native editor after readiness is revoked"
        );
        assert!(ui.modals.is_empty());
        submit(&mut ui);
        assert_eq!(executes.load(Ordering::SeqCst), 0);
        composing(&mut ui, false);
        run(&mut ui, |state| {
            assert!(
                !state
                    .files_window()
                    .creation
                    .active()
                    .get_untracked()
                    .unwrap()
                    .composing
                    .get_untracked(),
                "composition end must reach the current owner even without readiness"
            );
            state.poll_connection();
        });
        assert!(ui.modals.is_empty());
        assert_ne!(
            ui.focused,
            Some(ui.labels["Prepare root"]),
            "async target loss never restores a stale trigger"
        );
    }
}

#[test]
fn close_confirmation_waits_for_the_file_form_without_losing_its_capture() {
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match action.action {
            WireFileCreateAction::Capture { scope, .. } => captured(scope),
            _ => panic!("closing a form never executes"),
        })
    });
    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = files_ui(h, false);
    ui.press("Prepare root");
    ready(&mut ui, &mut h);
    change(&mut ui, "keep-this-name.txt");
    run(&mut ui, |state| {
        super::super::arbitration::queue_close(&state);
        assert_eq!(
            state
                .files_window()
                .creation
                .active()
                .get_untracked()
                .unwrap()
                .value
                .get_untracked(),
            "keep-this-name.txt"
        );
    });
    assert!(ui.modals.is_empty());
    assert!(!ui.has_test_id("global-close-dialog"));
    assert_eq!(ui.inputs.len(), 1);
    ui.press("Dismiss");
    assert!(ui.has_test_id("global-close-dialog"));
    assert!(ui.inputs.is_empty());
    assert_ne!(ui.focused, Some(ui.labels["Prepare root"]));
    run(&mut ui, |state| {
        assert_eq!(state.closes.with_untracked(|q| q.requests.len()), 1);
        assert!(
            state
                .prepare_file_name(capture(), root_key(), element_ref())
                .is_err()
        );
        assert!(!state.file_name_visible());
    });
}
