//! The macOS composer host: one retained AppKit editor behind NSH's public
//! native component seam, speaking [`octarium_ui_sessions::composer::protocol`].
//! A single serialized Proposal prop is atomic; callbacks carry that same owner.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSColor, NSEvent, NSEventModifierFlags, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSPasteboard, NSResponder, NSScrollView, NSTextDelegate, NSTextInputClient, NSTextView,
    NSTextViewDelegate, NSValidatedUserInterfaceItem, NSView,
};
use objc2_foundation::{
    NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};
use octarium_ui_sessions::composer::{
    binding::Proposal,
    protocol::{
        AttachmentPaste, CompletionEvent, CompletionKey, CompletionPolicy, EditorEvent,
        EditorMeasure, EditorSnapshot, EventKind, PasteFailure, Selection,
    },
};

use super::NativeView;

/// The NSH component name views mount the composer host under. The feature
/// crate declares the name it mounts; this module serves it.
pub use octarium_ui_sessions::composer::NATIVE_COMPONENT as NAME;

mod placeholder;
#[cfg(test)]
mod tests;

type Emit = dyn Fn(&str, serde_json::Value);

struct Events(Box<Emit>);

impl Events {
    fn emit(&self, name: &str, value: serde_json::Value) {
        (self.0)(name, value);
    }
}

struct State {
    view: Retained<NSTextView>,
    context: Events,
    adopted: RefCell<Option<Proposal>>,
    confirmed: RefCell<Option<EditorSnapshot>>,
    quarantine: RefCell<Option<String>>,
    pending: RefCell<Option<Proposal>>,
    font_family: RefCell<Option<String>>,
    font_size: Cell<f64>,
    font_pending: Cell<bool>,
    placeholder: RefCell<placeholder::Placeholder>,
    completion: RefCell<Option<CompletionPolicy>>,
    send_shortcut: RefCell<Option<String>>,
    occluded: Cell<bool>,
    applying: Cell<bool>,
    marked: Cell<bool>,
    measured: Cell<Option<EditorMeasure>>,
    measuring: Cell<bool>,
}

fn matches_stroke(stroke: &str, event: &NSEvent) -> bool {
    let Some((modifiers, key)) = stroke.rsplit_once('-') else {
        return false;
    };
    let flags = event.modifierFlags();
    let matching = [
        ("cmd", NSEventModifierFlags::Command),
        ("ctrl", NSEventModifierFlags::Control),
        ("alt", NSEventModifierFlags::Option),
        ("shift", NSEventModifierFlags::Shift),
    ]
    .into_iter()
    .all(|(name, flag)| flags.contains(flag) == modifiers.split('-').any(|m| m == name));
    matching
        && if key == "enter" {
            matches!(event.keyCode(), 36 | 76)
        } else {
            event
                .charactersIgnoringModifiers()
                .is_some_and(|chars| chars.to_string().eq_ignore_ascii_case(key))
        }
}

/// Shared by the retained host and the offscreen AppKit layout probe.
pub(super) fn measure_native(view: &NSTextView) -> Option<EditorMeasure> {
    let width = view.frame().size.width as f32;
    if width <= 0.0 {
        return None;
    }
    // SAFETY: the retained main-thread NSTextView owns both TextKit objects.
    let (Some(container), Some(layout)) = (unsafe { view.textContainer() }, unsafe {
        view.layoutManager()
    }) else {
        return None;
    };
    layout.ensureLayoutForTextContainer(&container);
    let used = layout.usedRectForTextContainer(&container);
    let extra = layout.extraLineFragmentRect();
    let font = typing_font(view)?;
    let natural = layout.defaultLineHeightForFont(&font);
    let insets = view.textContainerInset().height * 2.0;
    // A fallback run can be taller than the chosen typing face. Keep one real
    // fragment visible even at the short-screen floor. On non-final lines
    // AppKit includes inter-line spacing in caret/selection bounds as well.
    let glyphs = layout.numberOfGlyphs();
    let mut minimum = natural.max(extra.size.height);
    let mut index = 0;
    while index < glyphs {
        let mut range = NSRange::new(0, 0);
        // SAFETY: ensureLayout above covers this valid glyph and output range.
        let line =
            unsafe { layout.lineFragmentUsedRectForGlyphAtIndex_effectiveRange(index, &mut range) };
        if range.length == 0 {
            break;
        }
        index = range.location + range.length;
        minimum = minimum.max(line.size.height);
    }
    let height = (used.origin.y + used.size.height)
        .max(extra.origin.y + extra.size.height)
        .max(minimum)
        + insets;
    Some(EditorMeasure {
        width,
        height: height.ceil() as f32,
        minimum_height: (minimum + insets).ceil() as f32,
    })
}

const FILE_PASTE_TYPE: &str = "public.file-url";
const IMAGE_PASTE_TYPES: [(&str, &str); 6] = [
    ("public.png", "png"),
    ("public.jpeg", "jpeg"),
    ("com.compuserve.gif", "gif"),
    ("org.webmproject.webp", "webp"),
    ("public.tiff", "tiff"),
    ("com.microsoft.bmp", "bmp"),
];
const MAX_PASTED_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// One synchronous snapshot of an explicit native paste. This reads a supplied
/// pasteboard, so isolated offscreen probes need not touch the system clipboard.
pub(super) fn capture_paste(
    clipboard: &NSPasteboard,
    proposal: Proposal,
    snapshot: EditorSnapshot,
) -> Option<AttachmentPaste> {
    let types = clipboard.types()?;
    let has_files = types.containsObject(&NSString::from_str(FILE_PASTE_TYPE));
    let mut images = IMAGE_PASTE_TYPES
        .into_iter()
        .filter_map(|(kind, mime)| {
            let kind = NSString::from_str(kind);
            types.containsObject(&kind).then_some((kind, mime))
        })
        .peekable();
    if !has_files && images.peek().is_none() {
        return None;
    }
    let mut event = AttachmentPaste {
        proposal,
        snapshot,
        files: vec![],
        image: None,
        failure: None,
    };
    if has_files {
        if let Some(items) = clipboard.pasteboardItems() {
            // Same batch admission bound as the existing import owner.
            // Refuse the whole gesture rather than silently taking a prefix.
            if items.len() > 16 {
                event.failure = Some(PasteFailure::TooLarge);
            } else {
                event.files = items
                    .iter()
                    .filter_map(|item| item.stringForType(&NSString::from_str(FILE_PASTE_TYPE)))
                    .map(|url| url.to_string())
                    .filter(|url| !url.is_empty())
                    .collect();
            }
        }
        if !event.files.is_empty() || event.failure.is_some() {
            return Some(event);
        }
    }
    // Clipboard history providers may advertise several representations. A
    // missing, empty or oversized one need not mask a usable representation.
    // Snapshot it now; validation/decode and persistence stay with the worker.
    let mut oversized = false;
    for (kind, mime) in images {
        let Some(data) = clipboard.dataForType(&kind) else {
            continue;
        };
        if data.is_empty() {
            continue;
        }
        if data.len() > MAX_PASTED_IMAGE_BYTES {
            oversized = true;
            continue;
        }
        use base64::Engine as _;
        event.image = Some(format!(
            "data:image/{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(data.to_vec())
        ));
        return Some(event);
    }
    event.failure = Some(if oversized {
        PasteFailure::TooLarge
    } else {
        PasteFailure::Unsupported
    });
    Some(event)
}

#[cfg(test)]
mod paste_tests {
    use super::*;
    use objc2_foundation::NSData;
    use octarium_domain::session::DraftMode;
    use octarium_ui_sessions::composer::{binding::Source, protocol::EditorRequest};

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

impl State {
    /// Public AppKit command delegate: fall through unless this exact menu owns it.
    fn completion_command(&self, selector: Sel) -> bool {
        let key = if selector == sel!(moveUp:) {
            CompletionKey::Up
        } else if selector == sel!(moveDown:) {
            CompletionKey::Down
        } else if selector == sel!(insertNewline:) {
            CompletionKey::Accept
        } else if selector == sel!(cancelOperation:) {
            CompletionKey::Dismiss
        } else {
            return false;
        };
        self.completion_key(key)
    }

    fn completion_key(&self, key: CompletionKey) -> bool {
        if self.applying.get()
            || self.view.hasMarkedText()
            || self.pending.borrow().is_some()
            || self.quarantine.borrow().is_some()
        {
            return false;
        }
        let Some(policy) = self.completion.borrow().clone() else {
            return false;
        };
        let valid = self.adopted.borrow().as_ref().is_some_and(|proposal| {
            proposal.request.request_id == policy.request && proposal.source == policy.source
        }) && self.snapshot() == policy.snapshot
            && policy.snapshot.editable;
        if !valid {
            return false;
        }
        let Ok(data) = serde_json::to_value(CompletionEvent { key, policy }) else {
            return false;
        };
        // One in-flight key per policy. A fresh mounted claim re-enables commands.
        self.completion.borrow_mut().take();
        self.context.emit("completion", data);
        true
    }

    fn attachment_paste(&self) -> bool {
        let clipboard = NSPasteboard::generalPasteboard();
        if self.applying.get()
            || self.view.hasMarkedText()
            || !self.view.isEditable()
            || self.quarantine.borrow().is_some()
            || self.pending.borrow().is_some()
        {
            // Do not route attachment gestures into marked/disabled native text.
            return clipboard.types().is_some_and(|types| {
                [
                    "public.file-url",
                    "public.png",
                    "public.jpeg",
                    "com.compuserve.gif",
                    "org.webmproject.webp",
                    "public.tiff",
                    "com.microsoft.bmp",
                ]
                .into_iter()
                .any(|kind| types.containsObject(&NSString::from_str(kind)))
            });
        }
        let Some(proposal) = self.adopted.borrow().clone() else {
            return false;
        };
        let Some(event) = capture_paste(&clipboard, proposal, self.snapshot()) else {
            return false;
        };
        if let Ok(data) = serde_json::to_value(event) {
            self.context.emit("attachmentPaste", data);
        }
        true
    }

    fn owns_keyboard_focus(&self) -> bool {
        !self.occluded.get()
            && !self.view.isHiddenOrHasHiddenAncestor()
            && self.view.window().is_some_and(|window| {
                window
                    .firstResponder()
                    .is_some_and(|responder| std::ptr::eq(&*responder, &*self.view as &NSResponder))
            })
    }

    fn send_key_down(&self, event: &NSEvent) -> bool {
        if !self.owns_keyboard_focus() {
            return false;
        }
        let shortcut = self
            .send_shortcut
            .borrow()
            .as_deref()
            .is_some_and(|stroke| matches_stroke(stroke, event));
        // A fully typed /compact is ready to submit, not another completion
        // insertion. Handle plain Return before AppKit's completion delegate.
        let compact_return = matches!(event.keyCode(), 36 | 76)
            && !event.modifierFlags().intersects(
                NSEventModifierFlags::Command
                    | NSEventModifierFlags::Control
                    | NSEventModifierFlags::Option
                    | NSEventModifierFlags::Shift,
            )
            && !self.view.hasMarkedText()
            && self
                .adopted
                .borrow()
                .as_ref()
                .is_some_and(|proposal| proposal.source.key.is_some())
            && octarium_ui_sessions::compact_instructions(&self.view.string().to_string())
                == Some(None);
        if !shortcut && !compact_return {
            return false;
        }
        if event.isARepeat()
            || self.applying.get()
            || !self.view.isEditable()
            || self.quarantine.borrow().is_some()
        {
            return true;
        }
        if self.marked.get() && !self.view.hasMarkedText() {
            // The platform ended the composition without a text change
            // notification: publish the committed bytes before the send.
            self.changed();
        }
        if self.view.hasMarkedText() {
            // An input method is composing. Sending now would either commit the
            // marked text as typed (the raw pinyin, not the chosen characters)
            // or cut the composition off, so the shortcut belongs to the IME
            // until the candidate is committed.
            return true;
        }
        if self.pending.borrow().is_some() {
            return true;
        }
        if let Some(proposal) = self.adopted.borrow().clone() {
            let gesture = EditorEvent {
                kind: EventKind::Changed,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: self.snapshot(),
                marked: false,
            };
            if let Ok(data) = serde_json::to_value(gesture) {
                self.context.emit("send", data);
            }
        }
        true
    }

    fn snapshot(&self) -> EditorSnapshot {
        let selection = self.view.selectedRange();
        EditorSnapshot {
            text: self.view.string().to_string(),
            selection: Selection {
                anchor: selection.location,
                head: selection.location + selection.length,
            },
            editable: self.view.isEditable(),
        }
    }

    fn emit(&self, kind: EventKind, proposal: &Proposal, marked: bool) {
        let event = EditorEvent {
            kind,
            request_id: Some(proposal.request.request_id),
            source: Some(proposal.source.clone()),
            authority_request: Some(proposal.authority_request),
            current: self.snapshot(),
            marked,
        };
        if let Ok(data) = serde_json::to_value(event) {
            self.context.emit("editor", data);
        }
    }

    /// Read the same TextKit layout that draws the editor: real glyph wrapping,
    /// paragraph style, font, text-container width and trailing empty line. This
    /// is read-only even during IME; no proposal/selection setters are involved.
    fn measure(&self) -> Option<EditorMeasure> {
        measure_native(&self.view)
    }

    fn publish_measure(&self) {
        if self.measuring.replace(true) {
            return;
        }
        let measured = self.measure().filter(|measure| measure.valid());
        self.measuring.set(false);
        let Some(measure) = measured else {
            return;
        };
        if self.measured.replace(Some(measure)) != Some(measure)
            && let Ok(data) = serde_json::to_value(measure)
        {
            self.context.emit("measure", data);
        }
    }

    fn changed(&self) {
        self.view.setNeedsDisplay(true);
        self.publish_measure();
        if self.applying.get() || self.quarantine.borrow().is_some() {
            return;
        }
        let marked = self.view.hasMarkedText();
        let was_marked = self.marked.replace(marked);
        if let Some(proposal) = self.adopted.borrow().as_ref() {
            *self.confirmed.borrow_mut() = Some(self.snapshot());
            self.emit(EventKind::Changed, proposal, marked);
        }
        if !marked && self.font_pending.replace(false) {
            self.apply_font();
        }
        if was_marked && !marked {
            let pending = self.pending.borrow_mut().take();
            // A deferred request predates the committed IME bytes. Return it to
            // the coordinator after the old-source edit, never overwrite those
            // bytes before their original worker acknowledges them.
            if let Some(proposal) = pending {
                self.emit(EventKind::Rejected, &proposal, false);
            }
        }
    }

    /// Optional native-only handoff; absent/unsupported family uses system.
    /// The font owner must explicitly pass a resolved family, not infer NSH inheritance.
    fn apply_font(&self) {
        if self.quarantine.borrow().is_some() {
            return;
        }
        if self.view.hasMarkedText() {
            self.font_pending.set(true);
            return;
        }
        self.font_pending.set(false);
        let size = self.font_size.get();
        let system = NSFont::systemFontOfSize(size);
        let font = self
            .font_family
            .borrow()
            .as_ref()
            .and_then(|family| {
                // Do not carry the system descriptor's PostScript name into a
                // different family: AppKit otherwise resolves it back to SF.
                NSFont::fontWithName_size(&NSString::from_str(family), size)
            })
            .unwrap_or(system);
        // Same retained input, without text/selection setters. This entire
        // presentation update remains deferred while marked or quarantined.
        configure_font(&self.view, &font);
        self.view.setNeedsDisplay(true);
        self.publish_measure();
    }

    fn refresh_typing_attributes(&self) {
        if self.view.hasMarkedText() || self.quarantine.borrow().is_some() {
            return;
        }
        let Some(font) = typing_font(&self.view) else {
            return;
        };
        let color = self.view.textColor().unwrap_or_else(NSColor::textColor);
        let paragraph = self
            .view
            .defaultParagraphStyle()
            .unwrap_or_else(|| NSMutableParagraphStyle::new().into_super());
        let values: [&AnyObject; 3] = [&font, &color, &paragraph];
        let attributes = NSDictionary::from_slices(
            &[
                unsafe { NSFontAttributeName },
                unsafe { NSForegroundColorAttributeName },
                unsafe { NSParagraphStyleAttributeName },
            ],
            &values,
        );
        unsafe { self.view.setTypingAttributes(&attributes) };
    }

    fn apply(&self, proposal: Proposal) {
        if self.quarantine.borrow().is_some() {
            return;
        }
        if self.adopted.borrow().as_ref() == Some(&proposal) {
            return;
        }
        if self.view.hasMarkedText() {
            // The IME may have marked text before its selection notification.
            // Publish that real native observation before deferring the request.
            self.changed();
            *self.pending.borrow_mut() = Some(proposal);
            return;
        }
        let current = self.snapshot();
        let predecessor_matches = match (self.adopted.borrow().as_ref(), &proposal.predecessor) {
            (None, None) => true,
            (Some(previous), Some((id, snapshot))) => {
                previous.request.request_id == *id && &current == snapshot
            }
            _ => false,
        };
        if !predecessor_matches {
            // Publish and retain the actual old-owner observation before the
            // recoverable rejection, including selection-only races.
            self.changed();
            self.emit(EventKind::Rejected, &proposal, false);
            return;
        }
        self.applying.set(true);
        if self.view.string().to_string() != proposal.request.text {
            self.view
                .setString(&NSString::from_str(&proposal.request.text));
        }
        self.view.setEditable(proposal.request.editable);
        self.refresh_typing_attributes();
        // SAFETY: NSTextView implements AppKit's setAccessibilityLabel:; the
        // generated accessibility protocol is not enabled by the pinned adapter.
        let label = NSString::from_str(proposal.request.accessibility_label.as_ref());
        unsafe {
            let _: () = msg_send![&*self.view, setAccessibilityLabel: &*label];
        }
        self.view.setSelectable(true);
        if let Some(selection) = proposal.request.selection {
            let len = self.view.string().length();
            if selection.anchor <= len && selection.head <= len {
                let start = selection.anchor.min(selection.head);
                self.view.setSelectedRange(NSRange::new(
                    start,
                    selection.anchor.max(selection.head) - start,
                ));
            }
        }
        // Keep callbacks suppressed through readback and any quarantine.
        // Read back the actual native state, never acknowledge a reactive write.
        let snapshot = self.snapshot();
        let exact = snapshot.text == proposal.request.text
            && snapshot.editable == proposal.request.editable
            && proposal
                .request
                .selection
                .is_none_or(|selection| selection == snapshot.selection);
        if exact {
            *self.adopted.borrow_mut() = Some(proposal.clone());
            *self.confirmed.borrow_mut() = Some(snapshot);
            self.emit(EventKind::Adopted, &proposal, false);
        } else {
            // Terminal mount failure differs from a pre-setter stale request.
            // Do not expose candidate bytes as a Changed event or predecessor.
            *self.quarantine.borrow_mut() =
                Some("Native composer readback failed; input disabled for this mount".into());
            self.view.setEditable(false);
            self.pending.borrow_mut().take();
            self.font_pending.set(false);
            let event = EditorEvent {
                kind: EventKind::Quarantined,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source.clone()),
                authority_request: Some(proposal.authority_request),
                current: self.confirmed.borrow().clone().unwrap_or_default(),
                marked: false,
            };
            if let Ok(data) = serde_json::to_value(event) {
                self.context.emit("editor", data);
            }
        }
        self.applying.set(false);
        self.view.setNeedsDisplay(true);
        self.publish_measure();
    }
}

/// Let the focused composer claim plain Tab before the host moves focus.
/// A missing or stale completion claim leaves the event to normal dispatch.
pub fn accept_completion_tab(responder: &NSResponder, event: &NSEvent) -> bool {
    if event.keyCode() != 48
        || event.modifierFlags().intersects(
            NSEventModifierFlags::Command
                | NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Shift,
        )
    {
        return false;
    }
    let Some(view) = responder.downcast_ref::<ComposerText>() else {
        return false;
    };
    let state = view
        .ivars()
        .borrow()
        .as_ref()
        .and_then(std::rc::Weak::upgrade);
    state.is_some_and(|state| {
        state.owns_keyboard_focus() && state.completion_key(CompletionKey::Accept)
    })
}

define_class!(
    #[unsafe(super(NSTextView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<std::rc::Weak<State>>>]
    #[name = "OctariumSessionComposerText"]
    struct ComposerText;
    unsafe impl NSObjectProtocol for ComposerText {}
    impl ComposerText {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, rect: NSRect) {
            if let Some(state) = self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                state.placeholder.borrow().draw(self);
            }
            // SAFETY: the native editor is transparent. Let AppKit paint the
            // text, selection and caret above the decorative hint.
            unsafe { let _: () = msg_send![super(self), drawRect: rect]; }
        }
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            unsafe { let _: () = msg_send![super(self), setFrameSize: size]; }
            self.setNeedsDisplay(true);
            if let Some(state) = self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                state.publish_measure();
            }
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let state = self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade);
            if !state.is_some_and(|state| state.send_key_down(event))
                && !accept_completion_tab(self, event)
            {
                unsafe { let _: () = msg_send![super(self), keyDown: event]; }
            }
        }
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> objc2::runtime::Bool {
            let state = self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade);
            if state.is_some_and(|state| state.send_key_down(event)) {
                return objc2::runtime::Bool::YES;
            }
            unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }
        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, text: &AnyObject, selected: NSRange, replacement: NSRange) {
            // Even if the native bytes do not change, marked state can hide the hint.
            unsafe { let _: () = msg_send![super(self), setMarkedText: text, selectedRange: selected, replacementRange: replacement]; }
            self.setNeedsDisplay(true);
        }
        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            unsafe { let _: () = msg_send![super(self), unmarkText]; }
            self.setNeedsDisplay(true);
            if let Some(state) = self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade)
                && (state.marked.get() || state.font_pending.get())
                && !self.hasMarkedText()
            {
                state.changed();
            }
        }
        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> objc2::runtime::Bool {
            let accepted: objc2::runtime::Bool =
                unsafe { msg_send![super(self), resignFirstResponder] };
            if accepted.as_bool()
                && let Some(state) = self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade)
                && (state.marked.get() || state.font_pending.get())
                && !self.hasMarkedText()
            {
                state.changed();
            }
            accepted
        }

        #[unsafe(method(paste:))]
        fn paste(&self, sender: Option<&AnyObject>) {
            if !self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade).is_some_and(|state| state.attachment_paste()) {
                unsafe { let _: () = msg_send![super(self), paste: sender]; }
            }
        }
        #[unsafe(method(pasteAsPlainText:))]
        fn paste_plain(&self, sender: Option<&AnyObject>) {
            if !self.ivars().borrow().as_ref().and_then(std::rc::Weak::upgrade).is_some_and(|state| state.attachment_paste()) {
                unsafe { let _: () = msg_send![super(self), pasteAsPlainText: sender]; }
            }
        }
        #[unsafe(method(validateUserInterfaceItem:))]
        fn validate(&self, item: &ProtocolObject<dyn NSValidatedUserInterfaceItem>) -> objc2::runtime::Bool {
            if item.action() == Some(sel!(paste:)) && self.isEditable() && !self.hasMarkedText()
                && NSPasteboard::generalPasteboard().types().is_some_and(|types| std::iter::once(FILE_PASTE_TYPE).chain(IMAGE_PASTE_TYPES.map(|(kind, _)| kind)).any(|kind| types.containsObject(&NSString::from_str(kind)))) { return objc2::runtime::Bool::YES; }
            unsafe { msg_send![super(self), validateUserInterfaceItem: item] }
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<State>]
    #[name = "OctariumSessionComposerDelegate"]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSTextDelegate for Delegate {
        #[unsafe(method(textDidChange:))]
        fn text_changed(&self, _notification: &NSNotification) { self.ivars().changed(); }
    }
    unsafe impl NSTextViewDelegate for Delegate {
        #[unsafe(method(textView:doCommandBySelector:))]
        unsafe fn completion_command(&self, _view: &NSTextView, selector: Sel) -> bool {
            self.ivars().completion_command(selector)
        }
        // Also refuse native edits at admission, even if the failing setter
        // was editability itself. Candidate bytes never enter draft custody.
        #[unsafe(method(textView:shouldChangeTextInRange:replacementString:))]
        fn should_change(&self, _view: &NSTextView, _range: NSRange, _replacement: Option<&NSString>) -> bool {
            self.ivars().quarantine.borrow().is_none()
        }

        #[unsafe(method(textViewDidChangeSelection:))]
        fn selection_changed(&self, _notification: &NSNotification) { self.ivars().changed(); }
    }
);

// NSH 0.5 has no NativeComponent resize hook. The retained scroll view reports
// its actual post-frame document width; no timer or editor replacement is needed.
define_class!(
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Rc<State>>>]
    #[name = "OctariumSessionComposerScroll"]
    struct ComposerScroll;
    unsafe impl NSObjectProtocol for ComposerScroll {}
    impl ComposerScroll {
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            unsafe { let _: () = msg_send![super(self), setFrameSize: size]; }
            if let Some(state) = self.ivars().borrow().as_ref() {
                state.publish_measure();
            }
        }
    }
);

struct Host {
    scroller: Retained<ComposerScroll>,
    state: Rc<State>,
    _delegate: Retained<Delegate>,
    reported_focus: bool,
}

/// Keep the chosen typing face, not the first glyph's CJK fallback returned by
/// NSTextView.font(). Reading that fallback back into typing changes later Latin.
fn typing_font(view: &NSTextView) -> Option<Retained<NSFont>> {
    // SAFETY: these are AppKit's typed font attributes on our plain text view.
    view.typingAttributes()
        .objectForKey(unsafe { NSFontAttributeName })
        .and_then(|value| value.downcast::<NSFont>().ok())
        .or_else(|| view.font())
}

/// Natural fragments size AppKit's caret/selection; reading leading belongs
/// between them, not in a fixed min/max fragment that stretches the caret.
/// No maximum allows CJK/emoji fallback runs to retain their native metrics.
fn configure_font(view: &NSTextView, font: &NSFont) {
    view.setFont(Some(font));
    let natural = unsafe { view.layoutManager() }
        .expect("composer has a TextKit layout manager")
        .defaultLineHeightForFont(font);
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineSpacing(
        (font.pointSize()
            * f64::from(
                octarium_ui_theme::design::typography::COMPOSER.line_height
                    / octarium_ui_theme::design::typography::COMPOSER.size,
            )
            - natural)
            .max(0.0),
    );
    view.setDefaultParagraphStyle(Some(&paragraph));
    // SAFETY: our retained plain-text storage, paragraph-style key and value.
    // Updating attributes changes layout only, not UTF-16 selection or bytes.
    unsafe {
        if let Some(storage) = view.textStorage() {
            storage.addAttribute_value_range(
                NSParagraphStyleAttributeName,
                &paragraph,
                NSRange::new(0, storage.length()),
            );
        }
        let color = view.textColor().unwrap_or_else(NSColor::textColor);
        let values: [&AnyObject; 3] = [font, &color, &paragraph];
        let attributes = NSDictionary::from_slices(
            &[
                NSFontAttributeName,
                NSForegroundColorAttributeName,
                NSParagraphStyleAttributeName,
            ],
            &values,
        );
        view.setTypingAttributes(&attributes);
    }
}

/// Construction-only style; never called as part of adoption or composition.
pub(super) fn configure_text_view(view: &NSTextView) {
    view.setEditable(false);
    view.setRichText(false);
    view.setImportsGraphics(false);
    view.setDrawsBackground(false);
    view.setTextColor(Some(&NSColor::textColor()));
    view.setInsertionPointColor(Some(&NSColor::textColor()));
    configure_font(
        view,
        &NSFont::systemFontOfSize(f64::from(
            octarium_ui_theme::design::typography::COMPOSER.size,
        )),
    );
    view.setTextContainerInset(NSSize::new(
        f64::from(octarium_ui_theme::design::dimension::COMPOSER_INSET_X),
        f64::from(octarium_ui_theme::design::dimension::COMPOSER_INSET_BOTTOM),
    ));
    view.setVerticallyResizable(true);
    view.setHorizontallyResizable(false);
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    view.setMinSize(NSSize::new(0.0, 0.0));
    view.setMaxSize(NSSize::new(f64::MAX, f64::MAX));
    // Undo across source replacement must never resurrect another draft.
    view.setAllowsUndo(false);
    // SAFETY: the main-thread text view owns its text container.
    if let Some(container) = unsafe { view.textContainer() } {
        container.setWidthTracksTextView(true);
        container.setLineFragmentPadding(0.0);
        container.setContainerSize(NSSize::new(400.0, f64::MAX));
    }
}

impl Host {
    fn new(context: Events, mtm: MainThreadMarker) -> Self {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 96.0));
        let scroller = ComposerScroll::alloc(mtm).set_ivars(RefCell::new(None));
        let scroller: Retained<ComposerScroll> =
            unsafe { msg_send![super(scroller), initWithFrame: frame] };
        let view = ComposerText::alloc(mtm).set_ivars(RefCell::new(None));
        let view: Retained<ComposerText> = unsafe { msg_send![super(view), initWithFrame: frame] };
        configure_text_view(&view);
        // The draft keeps native wheel/trackpad/caret scrolling without a bar.
        scroller.setHasVerticalScroller(false);
        scroller.setHasHorizontalScroller(false);
        scroller.setAutohidesScrollers(true);
        scroller.setDrawsBackground(false);
        scroller.setDocumentView(Some(&view));
        let state = Rc::new(State {
            view: Retained::from(&*view as &NSTextView),
            context,
            adopted: RefCell::new(None),
            confirmed: RefCell::new(None),
            quarantine: RefCell::new(None),
            pending: RefCell::new(None),
            font_family: RefCell::new(None),
            font_size: Cell::new(f64::from(
                octarium_ui_theme::design::typography::COMPOSER.size,
            )),
            font_pending: Cell::new(false),
            placeholder: RefCell::default(),
            completion: RefCell::new(None),
            send_shortcut: RefCell::new(None),
            occluded: Cell::new(false),
            applying: Cell::new(false),
            marked: Cell::new(false),
            measured: Cell::new(None),
            measuring: Cell::new(false),
        });
        *view.ivars().borrow_mut() = Some(Rc::downgrade(&state));
        *scroller.ivars().borrow_mut() = Some(state.clone());
        let delegate = Delegate::alloc(mtm).set_ivars(state.clone());
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        state
            .view
            .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Self {
            scroller,
            state,
            _delegate: delegate,
            reported_focus: false,
        }
    }
}

impl NativeView for Host {
    fn view(&self) -> Retained<NSView> {
        Retained::from(&*self.scroller as &NSView)
    }
    fn command(&mut self, name: &str, _args: &serde_json::Value) {
        if name == "commitComposition" {
            if self.state.view.hasMarkedText() {
                self.state.view.unmarkText();
                self.state.view.didChangeText();
            }
            return;
        }
        if !matches!(name, "restoreFocus" | "observeFocus") {
            return;
        }
        let focused = self.state.view.window().is_some_and(|window| {
            if name == "restoreFocus" {
                window.makeFirstResponder(Some(&self.state.view));
            }
            window.firstResponder().is_some_and(|responder| {
                std::ptr::eq(
                    &*responder,
                    &*self.state.view as &objc2_app_kit::NSResponder,
                )
            })
        });
        if focused && (!self.reported_focus || name == "restoreFocus") {
            self.state.context.emit("focused", serde_json::Value::Null);
        }
        self.reported_focus = focused;
    }
    fn set_prop(&mut self, name: &str, value: Option<&serde_json::Value>) {
        if name == "textColor"
            && let Some(color) = value.and_then(srgb)
        {
            self.state.view.setTextColor(Some(&color));
            self.state.view.setInsertionPointColor(Some(&color));
            self.state.refresh_typing_attributes();
        }
        if name == "placeholder" {
            self.state.placeholder.borrow_mut().text = value
                .and_then(|value| value.as_str())
                .map(NSString::from_str);
            self.state.view.setNeedsDisplay(true);
        }
        if name == "placeholderColor" {
            self.state.placeholder.borrow_mut().color = value.and_then(srgb);
            self.state.view.setNeedsDisplay(true);
        }
        if name == "sendShortcut" {
            *self.state.send_shortcut.borrow_mut() =
                value.and_then(|v| v.as_str()).map(str::to_owned);
        }
        if name == "occluded" {
            self.state
                .occluded
                .set(value.and_then(|v| v.as_bool()).unwrap_or(false));
        }
        if name == "completion" {
            *self.state.completion.borrow_mut() = value
                .cloned()
                .and_then(|value| serde_json::from_value::<CompletionPolicy>(value).ok());
        }
        if name == "fontFamily" {
            *self.state.font_family.borrow_mut() =
                value.and_then(|value| value.as_str()).map(str::to_owned);
            self.state.apply_font();
        }
        if name == "fontSize" {
            let default = f64::from(octarium_ui_theme::design::typography::COMPOSER.size);
            self.state.font_size.set(
                value
                    .and_then(|value| value.as_f64())
                    .filter(|size| size.is_finite() && *size > 0.0)
                    .unwrap_or(default),
            );
            self.state.apply_font();
        }
        if name == "proposal"
            && let Some(proposal) = value
                .cloned()
                .and_then(|value| serde_json::from_value::<Proposal>(value).ok())
        {
            self.state.apply(proposal);
        }
    }
}

fn srgb(value: &serde_json::Value) -> Option<Retained<NSColor>> {
    let (rgb, alpha) = if let Some(rgb) = value.as_u64() {
        (rgb, 1.0)
    } else {
        (
            value.get("rgb")?.as_u64()?,
            value.get("alpha")?.as_f64()?.clamp(0.0, 1.0),
        )
    };
    Some(NSColor::colorWithSRGBRed_green_blue_alpha(
        ((rgb >> 16) & 255) as f64 / 255.0,
        ((rgb >> 8) & 255) as f64 / 255.0,
        (rgb & 255) as f64 / 255.0,
        alpha,
    ))
}

/// Build the same retained editor for an alternate desktop host. The caller
/// mounts its NSView and routes events to its own NSH component context.
pub fn native_host(emit: impl Fn(&str, serde_json::Value) + 'static) -> Box<dyn NativeView> {
    Box::new(Host::new(
        Events(Box::new(emit)),
        MainThreadMarker::new().expect("native component on main thread"),
    ))
}
