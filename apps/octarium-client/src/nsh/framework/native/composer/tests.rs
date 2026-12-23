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

mod paste_tests {
    use objc2_foundation::NSData;
    use octarium_domain::session::DraftMode;
    use octarium_ui_sessions::composer::{binding::Source, protocol::EditorRequest};

    use super::super::*;

    fn capture(board: &NSPasteboard) -> Option<AttachmentPaste> {
        capture_paste(
            board,
            Proposal {
                request: EditorRequest::default(),
                source: Source {
                    key: None,
                    slot: DraftMode::Prompt,
                    binding: 1,
                    restoration: 1,
                },
                authority_request: 1,
                observed_context: None,
                predecessor: None,
            },
            EditorSnapshot::default(),
        )
    }

    #[test]
    fn skips_oversized_image_representation_without_raising_limit() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        board.clearContents();
        let large = vec![0; MAX_PASTED_IMAGE_BYTES + 1];
        assert!(board.setData_forType(
            Some(&NSData::with_bytes(&large)),
            &NSString::from_str("public.png"),
        ));
        assert!(matches!(
            capture(&board).unwrap().failure,
            Some(PasteFailure::TooLarge)
        ));
        // Capture selects and snapshots bytes; image decoding runs downstream.
        assert!(board.setData_forType(
            Some(&NSData::with_bytes(b"sample")),
            &NSString::from_str("public.tiff"),
        ));
        let fallback = capture(&board).unwrap();
        assert!(fallback.failure.is_none());
        assert_eq!(
            fallback.image.as_deref(),
            Some("data:image/tiff;base64,c2FtcGxl")
        );
    }

    #[test]
    fn empty_file_url_does_not_hide_image_and_text_only_stays_native() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        board.clearContents();
        assert!(board.setString_forType(
            &NSString::from_str("sample"),
            &NSString::from_str("public.utf8-plain-text"),
        ));
        assert!(capture(&board).is_none());

        assert!(board.setString_forType(
            &NSString::from_str(""),
            &NSString::from_str(FILE_PASTE_TYPE)
        ));
        assert!(board.setData_forType(
            Some(&NSData::with_bytes(b"sample")),
            &NSString::from_str("public.png"),
        ));
        let fallback = capture(&board).unwrap();
        assert!(fallback.files.is_empty() && fallback.failure.is_none());
        assert_eq!(
            fallback.image.as_deref(),
            Some("data:image/png;base64,c2FtcGxl")
        );
    }
}
