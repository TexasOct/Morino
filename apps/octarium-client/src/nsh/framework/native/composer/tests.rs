use super::*;

#[test]
fn host_events_preserve_names_payloads_and_order() {
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink = received.clone();
    let events = Events(Box::new(move |name, value| {
        sink.borrow_mut().push((name.to_owned(), value));
    }));
    let editor = serde_json::json!({"binding": 7, "text": "中文😀"});
    let focused = serde_json::json!(true);
    events.emit("editor", editor.clone());
    events.emit("focused", focused.clone());
    assert_eq!(
        *received.borrow(),
        vec![
            ("editor".to_owned(), editor),
            ("focused".to_owned(), focused)
        ]
    );
}
