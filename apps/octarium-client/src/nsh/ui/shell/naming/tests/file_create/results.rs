use octarium_api::files::operations::{FileOperationRefusal, FileOperationStatus};
use octarium_wire::files::create::{WireFileCreateReply, WireFileCreateValue};

use super::*;

#[test]
fn failed_create_keeps_the_name_and_shows_only_the_outcome_until_dismissed() {
    use octarium_protocol::Outcome;
    for lost in [false, true] {
        let executions = Arc::new(AtomicUsize::new(0));
        let count = executions.clone();
        let peer = files_peer(Arc::default(), move |request| {
            if request.name.as_str() != OPERATION_FILE_CREATE {
                return None;
            }
            let request: WireFileCreateRequest =
                serde_json::from_value(request.arguments.clone()).unwrap();
            Some(match request.action {
                WireFileCreateAction::Capture { scope, .. } => captured(scope),
                WireFileCreateAction::Execute { intent, .. } => {
                    count.fetch_add(1, Ordering::SeqCst);
                    if lost {
                        Outcome::Unknown {
                            reason: "transport detail".into(),
                        }
                    } else {
                        let Outcome::Completed { body } = receipt(intent) else {
                            unreachable!()
                        };
                        let mut reply: WireFileCreateReply = serde_json::from_value(body).unwrap();
                        let WireFileCreateValue::Original {
                            record: Some(record),
                            ..
                        } = &mut reply.value
                        else {
                            unreachable!()
                        };
                        let mut refused = record.to_api().unwrap();
                        refused.status = FileOperationStatus::Refused {
                            reason: FileOperationRefusal::Collision,
                            detail: "A file with that name already exists.".into(),
                        };
                        *record = (&refused).into();
                        Outcome::Completed {
                            body: serde_json::to_value(reply).unwrap(),
                        }
                    }
                }
                _ => panic!("no Inspect or replay from the form"),
            })
        });
        let mut h = FilesHarness::new();
        h.install(&peer);
        let (mut ui, mut h) = files_ui(h, false);
        ui.press("New file");
        ready(&mut ui, &mut h);
        change(&mut ui, "example.txt");
        submit(&mut ui);
        let message = if lost {
            "Couldn’t confirm creation. Check the folder before trying again."
        } else {
            "A file with that name already exists."
        };
        until(&mut ui, &mut h, |ui| {
            ui.texts.values().any(|s| s == message)
        });
        assert_eq!(ui.inputs.len(), 1);
        assert!(!ui.labels.contains_key("Check original receipt"));
        ui.press("Dismiss");
        assert!(ui.inputs.is_empty());
        assert_eq!(executions.load(Ordering::SeqCst), 1);
    }
}
