//! Explicit receipt queries are not another creation or a foreground selection.
use octarium_protocol::Outcome;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    files::create::{WireFileCreateReply, WireFileCreateValue},
};

use super::*;

#[test]
fn original_check_is_single_flight_and_late_result_survives_hide_and_navigation() {
    let captures = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let inspections = Arc::new(AtomicUsize::new(0));
    let original = Arc::new(Mutex::new(None));
    let (entered, waiting) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let cc = captures.clone();
    let ec = executes.clone();
    let ic = inspections.clone();
    let retained = original.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match action.action {
            WireFileCreateAction::Capture { scope, .. } => {
                cc.fetch_add(1, Ordering::SeqCst);
                captured(scope)
            }
            WireFileCreateAction::Execute { intent, .. } => {
                ec.fetch_add(1, Ordering::SeqCst);
                *retained.lock().unwrap() = Some(intent);
                Outcome::Unknown {
                    reason: "lost original reply".into(),
                }
            }
            WireFileCreateAction::Inspect { key } => {
                ic.fetch_add(1, Ordering::SeqCst);
                let intent = retained.lock().unwrap().clone().unwrap();
                assert_eq!(key.to_api().unwrap(), intent.to_api().unwrap().key);
                entered.send(()).unwrap();
                released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                receipt(intent)
            }
        })
    });
    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = files_ui(h, false);
    ui.press("Prepare root");
    ready(&mut ui, &mut h);
    change(&mut ui, "original.txt");
    submit(&mut ui);
    // Durable progress can render before the execution worker has released its
    // permit. Wait for query admission, not just an intermediate status string.
    until(&mut ui, &mut h, |ui| {
        ui.texts.values().any(|s| s.contains("unknown")) && query_enabled(ui)
    });
    let check = ui.labels["Check original receipt"];
    ui.press("Check original receipt");
    // Queued is already single-flight, before the runtime drains the mailbox.
    assert!(ui.accessibility[&check].state.disabled);
    ui.press("Check original receipt");
    h.pump();
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    ui.press("Dismiss");
    run(&mut ui, |state| {
        state.model.update(|m| {
            m.request += 1;
            m.files.scope = None;
        });
        state.poll_connection();
    });
    let focus = ui.focused;
    release.send(()).unwrap();
    // Poll hidden custody until the query settles, without resuming the form.
    // Delivery must neither mount a dialog nor change the current focus.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.pump();
        let settled = Rc::new(Cell::new(false));
        let output = settled.clone();
        run(&mut ui, move |state| {
            state.poll_connection();
            output.set(
                state
                    .file_creation
                    .active()
                    .get_untracked()
                    .unwrap()
                    .check_enabled()
                    .get_untracked(),
            );
        });
        assert_eq!(ui.focused, focus);
        assert!(!ui.labels.contains_key("Check original receipt"));
        if settled.get() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "late receipt did not reach its retained form"
        );
        thread::yield_now();
    }
    run(&mut ui, |state| assert!(state.resume_file_name()));
    assert!(
        ui.texts
            .values()
            .any(|s| s.contains("File creation is durably confirmed."))
    );
    assert!(ui.inputs.values().all(|input| !input.editable));
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
    assert_eq!(inspections.load(Ordering::SeqCst), 1);
}

#[test]
fn missing_failed_and_busy_queries_do_not_erase_a_durable_creation_receipt() {
    let inspections = Arc::new(AtomicUsize::new(0));
    let executes = Arc::new(AtomicUsize::new(0));
    let ic = inspections.clone();
    let ec = executes.clone();
    let peer = files_peer(Arc::default(), move |request| {
        if request.name.as_str() != OPERATION_FILE_CREATE {
            return None;
        }
        let action: WireFileCreateRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        Some(match action.action {
            WireFileCreateAction::Capture { scope, .. } => captured(scope),
            WireFileCreateAction::Execute { intent, .. } => {
                ec.fetch_add(1, Ordering::SeqCst);
                receipt(intent)
            }
            WireFileCreateAction::Inspect { key } => match ic.fetch_add(1, Ordering::SeqCst) {
                0 => Outcome::Completed {
                    body: serde_json::to_value(WireFileCreateReply {
                        schema: WIRE_SCHEMA_VERSION,
                        value: WireFileCreateValue::Original { key, record: None },
                    })
                    .unwrap(),
                },
                1 => Outcome::Unknown {
                    reason: "query transport unavailable".into(),
                },
                _ => Outcome::Failed {
                    error: octarium_protocol::ErrorBody::new("busy", "original journal is locked"),
                },
            },
        })
    });
    let mut h = FilesHarness::new();
    h.install(&peer);
    let (mut ui, mut h) = files_ui(h, true);
    ui.press("Prepare root");
    ready(&mut ui, &mut h);
    change(&mut ui, "confirmed.txt");
    submit(&mut ui);
    until(&mut ui, &mut h, |ui| {
        ui.texts
            .values()
            .any(|s| s.contains("File creation is durably confirmed."))
            && query_enabled(ui)
    });
    ui.press("Check original receipt");
    until(&mut ui, &mut h, |ui| {
        ui.texts.values().any(|s| s.contains("no daemon record")) && query_enabled(ui)
    });
    assert!(
        ui.texts
            .values()
            .any(|s| s.contains("File creation is durably confirmed."))
    );
    ui.press("Check original receipt");
    until(&mut ui, &mut h, |ui| {
        ui.texts
            .values()
            .any(|s| s.contains("query transport unavailable"))
            && query_enabled(ui)
    });
    assert!(
        ui.texts
            .values()
            .any(|s| s.contains("File creation is durably confirmed."))
    );
    assert!(ui.inputs.values().all(|input| !input.editable));
    assert!(
        !ui.texts
            .values()
            .any(|s| s.contains("The original outcome is unknown."))
    );
    ui.press("Check original receipt");
    until(&mut ui, &mut h, |ui| {
        ui.texts
            .values()
            .any(|s| s.contains("original journal is locked"))
            && query_enabled(ui)
    });
    assert!(
        ui.texts
            .values()
            .any(|s| s.contains("File creation is durably confirmed."))
    );
    assert!(
        ui.texts
            .values()
            .any(|s| s.contains("The original record is busy."))
    );
    assert!(
        !ui.texts
            .values()
            .any(|s| s.contains("The original outcome is unknown."))
    );
    assert!(ui.inputs.values().all(|input| !input.editable));
    assert_eq!(inspections.load(Ordering::SeqCst), 3);
    assert_eq!(executes.load(Ordering::SeqCst), 1);
}

fn query_enabled(ui: &MenuHarness) -> bool {
    ui.labels
        .get("Check original receipt")
        .is_some_and(|id| !ui.accessibility[id].state.disabled)
}
