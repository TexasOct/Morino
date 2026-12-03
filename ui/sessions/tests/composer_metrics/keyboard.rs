//! Real AppKit key events: editing remains NSTextView's responsibility.
use objc2::{ClassType, MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_foundation::{NSPoint, NSRange, NSString};
use octarium_api::{BackendId, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, session::DraftMode, workspace::WorkspaceId};
use octarium_ui_sessions::composer::{
    binding::{Proposal, Source},
    protocol::{
        CompletionEvent, CompletionKey, CompletionPolicy, EditorEvent, EditorRequest,
        EditorSnapshot, EventKind, Selection,
    },
};

use super::Fixture;

fn arrow(f: &Fixture, right: bool, modifiers: NSEventModifierFlags, repeat: bool) {
    let key = if right { "\u{f703}" } else { "\u{f702}" };
    // Hardware arrows include these flags even without a user modifier.
    let modifiers = modifiers | NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function;
    key_down(f, key, if right { 124 } else { 123 }, modifiers, repeat);
}

fn key_down(f: &Fixture, key: &str, code: u16, modifiers: NSEventModifierFlags, repeat: bool) {
    let key = NSString::from_str(key);
    // SAFETY: documented AppKit event constructor, with a nil graphics context.
    let event: Retained<NSEvent> = unsafe {
        msg_send![NSEvent::class(),
            keyEventWithType: NSEventType::KeyDown,
            location: NSPoint::new(0.0, 0.0),
            modifierFlags: modifiers,
            timestamp: 0.0f64,
            windowNumber: f._window.windowNumber(),
            context: Option::<&AnyObject>::None,
            characters: &*key,
            charactersIgnoringModifiers: &*key,
            isARepeat: repeat,
            keyCode: code
        ]
    };
    // The window is intentionally offscreen, so NSApplication has no key
    // window to dispatch to. Exercise window/responder dispatch directly.
    f._window.sendEvent(&event);
}

fn selected(f: &Fixture, location: usize, length: usize) {
    let expected = NSRange::new(location, length);
    assert_eq!(f.view.selectedRange(), expected, "native caret/selection");
    let events = f.events.borrow();
    let event: EditorEvent = events
        .iter()
        .rev()
        .find_map(|(name, value)| {
            (name == "editor").then(|| serde_json::from_value(value.clone()).unwrap())
        })
        .expect("selection is published to the composer");
    assert!(matches!(event.kind, EventKind::Changed));
    assert_eq!(event.request_id, Some(1));
    assert_eq!(event.current.text, f.view.string().to_string());
    assert_eq!(
        event.current.selection,
        Selection {
            anchor: location,
            head: location + length
        }
    );
}

fn send_shortcut(mtm: MainThreadMarker) {
    let mut f = Fixture::new(mtm);
    f.width(400.0);
    f.propose(1, "draft", Selection { anchor: 5, head: 5 });
    assert!(f._window.makeFirstResponder(Some(&f.view)));
    f.host
        .set_prop("sendShortcut", Some(&serde_json::json!("cmd-enter")));
    let command = NSEventModifierFlags::Command;
    let sends = || {
        f.events
            .borrow()
            .iter()
            .filter(|(name, _)| name == "send")
            .count()
    };
    key_down(&f, "\r", 36, command, false);
    assert_eq!(sends(), 1);
    key_down(&f, "\r", 36, command, true);
    assert_eq!(sends(), 1);
    assert_eq!(f.view.string().to_string(), "draft");
    key_down(&f, "\r", 36, NSEventModifierFlags::empty(), false);
    assert_eq!(f.view.string().to_string(), "draft\n");
    assert_eq!(sends(), 1);
    f.host.set_prop("sendShortcut", None);
    key_down(&f, "\r", 36, command, false);
    assert_eq!(sends(), 1);
}

fn compact_return(mtm: MainThreadMarker) {
    let mut f = Fixture::new(mtm);
    f.width(400.0);
    let mut proposal = Proposal {
        request: EditorRequest {
            request_id: 1,
            text: "/compact".into(),
            selection: Some(Selection { anchor: 8, head: 8 }),
            editable: true,
            ..Default::default()
        },
        source: Source {
            key: Some(SessionKey {
                workspace: WorkspaceKey {
                    backend: BackendId::parse("compact-return").unwrap(),
                    workspace: WorkspaceId::new(),
                },
                session: SessionId::new("compact-return"),
            }),
            slot: DraftMode::Prompt,
            binding: 7,
            restoration: 1,
        },
        authority_request: 9,
        observed_context: None,
        predecessor: None,
    };
    f.host
        .set_prop("proposal", Some(&serde_json::to_value(&proposal).unwrap()));
    assert!(f._window.makeFirstResponder(Some(&f.view)));
    let policy = CompletionPolicy {
        menu: 1,
        request: proposal.request.request_id,
        source: proposal.source.clone(),
        snapshot: EditorSnapshot {
            text: proposal.request.text.clone(),
            selection: proposal.request.selection.unwrap(),
            editable: true,
        },
    };
    f.host
        .set_prop("completion", Some(&serde_json::to_value(policy).unwrap()));

    let none = NSEventModifierFlags::empty();
    key_down(&f, "\r", 36, none, false);
    key_down(&f, "\r", 36, none, true);
    let events = f.events.borrow();
    let sends: Vec<_> = events.iter().filter(|(name, _)| name == "send").collect();
    assert_eq!(sends.len(), 1);
    assert!(!events.iter().any(|(name, _)| name == "completion"));
    let send: EditorEvent = serde_json::from_value(sends[0].1.clone()).unwrap();
    assert_eq!(send.request_id, Some(1));
    assert_eq!(send.current.text, "/compact");
    // Keep the text until the owner presents the receipt-backed draft clear.
    assert_eq!(f.view.string().to_string(), "/compact");
    drop(events);
    proposal.predecessor = Some((1, send.current));
    proposal.request.request_id = 2;
    proposal.request.text.clear();
    proposal.request.selection = Some(Selection::default());
    f.host
        .set_prop("proposal", Some(&serde_json::to_value(&proposal).unwrap()));
    assert_eq!(f.view.string().to_string(), "");
}

fn slash_completion_tab(mtm: MainThreadMarker) {
    let mut f = Fixture::new(mtm);
    f.width(400.0);
    f.propose(1, "/co", Selection { anchor: 3, head: 3 });
    assert!(f._window.makeFirstResponder(Some(&f.view)));
    let adopted: EditorEvent = f
        .events
        .borrow()
        .iter()
        .filter(|(name, _)| name == "editor")
        .map(|(_, data)| serde_json::from_value::<EditorEvent>(data.clone()).unwrap())
        .find(|event| event.kind == EventKind::Adopted)
        .unwrap();
    let policy = CompletionPolicy {
        menu: 1,
        request: adopted.request_id.unwrap(),
        source: adopted.source.unwrap(),
        snapshot: adopted.current,
    };
    f.host
        .set_prop("completion", Some(&serde_json::to_value(&policy).unwrap()));

    key_down(&f, "\t", 48, NSEventModifierFlags::empty(), false);
    let events = f.events.borrow();
    let mut completions = events.iter().filter(|(name, _)| name == "completion");
    let (_, data) = completions
        .next()
        .expect("Tab accepts the slash suggestion");
    assert_eq!(
        serde_json::from_value::<CompletionEvent>(data.clone()).unwrap(),
        CompletionEvent {
            key: CompletionKey::Accept,
            policy
        },
    );
    assert!(completions.next().is_none());
    assert!(!events.iter().any(|(name, _)| name == "send"));
    assert_eq!(f.view.string().to_string(), "/co");
    assert!(
        f._window
            .firstResponder()
            .is_some_and(|r| { std::ptr::eq(&*r, &*f.view as &objc2_app_kit::NSResponder,) })
    );
}

pub(super) fn run(mtm: MainThreadMarker) {
    send_shortcut(mtm);
    compact_return(mtm);
    slash_completion_tab(mtm);
    let mut f = Fixture::new(mtm);
    f.width(400.0);
    f.propose(
        1,
        "draft pasted",
        Selection {
            anchor: 12,
            head: 12,
        },
    );
    assert!(f._window.makeFirstResponder(Some(&f.view)));
    let none = NSEventModifierFlags::empty();
    arrow(&f, false, none, false);
    selected(&f, 11, 0);
    arrow(&f, false, none, true);
    selected(&f, 10, 0);
    arrow(&f, true, none, false);
    selected(&f, 11, 0);
    arrow(&f, false, NSEventModifierFlags::Shift, false);
    selected(&f, 10, 1);
    arrow(&f, true, NSEventModifierFlags::Shift, false);
    selected(&f, 11, 0);
    arrow(&f, false, NSEventModifierFlags::Option, false);
    selected(&f, 6, 0);
    arrow(&f, true, NSEventModifierFlags::Option, false);
    selected(&f, 12, 0);
    arrow(&f, false, NSEventModifierFlags::Command, false);
    selected(&f, 0, 0);
    arrow(&f, true, NSEventModifierFlags::Command, false);
    selected(&f, 12, 0);
    assert_eq!(f.view.string().to_string(), "draft pasted");

    // UTF-16 snapshots must not split surrogate pairs, combining characters or
    // a joined emoji when AppKit advances by one visible character.
    f.text("中a😀e\u{301}👩‍💻");
    f.view.setSelectedRange(NSRange::new(11, 0));
    for location in [6, 4, 2, 1, 0] {
        arrow(&f, false, none, false);
        selected(&f, location, 0);
    }
    for location in [1, 2, 4, 6, 11] {
        arrow(&f, true, none, false);
        selected(&f, location, 0);
    }
    f.view.setSelectedRange(NSRange::new(1, 5));
    arrow(&f, false, none, false);
    selected(&f, 1, 0);
    f.view.setSelectedRange(NSRange::new(1, 5));
    arrow(&f, true, none, false);
    selected(&f, 6, 0);
    assert_eq!(f.view.string().to_string(), "中a😀e\u{301}👩‍💻");

    f.text("first\nsecond\nthird");
    f.view.setSelectedRange(NSRange::new(9, 0));
    arrow(&f, false, NSEventModifierFlags::Command, false);
    selected(&f, 6, 0);
    arrow(&f, true, NSEventModifierFlags::Command, false);
    selected(&f, 12, 0);
    arrow(&f, true, none, false);
    selected(&f, 13, 0);
    arrow(&f, false, none, false);
    selected(&f, 12, 0);
    assert_eq!(f.view.string().to_string(), "first\nsecond\nthird");
}
