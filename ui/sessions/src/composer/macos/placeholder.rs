//! The hint uses TextKit like the body, but never enters the editor's storage.
use objc2::{AnyThread, runtime::AnyObject};
use objc2_app_kit::{
    NSColor, NSFontAttributeName, NSForegroundColorAttributeName, NSLayoutManager, NSLineBreakMode,
    NSParagraphStyleAttributeName, NSTextContainer, NSTextInputClient, NSTextStorage, NSTextView,
};
use objc2_foundation::{NSAttributedString, NSDictionary, NSSize, NSString};

use super::typing_font;

#[derive(Default)]
pub(super) struct Placeholder {
    pub(super) text: Option<objc2::rc::Retained<NSString>>,
    pub(super) color: Option<objc2::rc::Retained<NSColor>>,
}

impl Placeholder {
    pub(super) fn draw(&self, view: &NSTextView) {
        let Some(text) = self.text.as_ref().filter(|text| text.length() != 0) else {
            return;
        };
        if view.string().length() != 0 || view.hasMarkedText() {
            return;
        }
        // SAFETY: the retained main-thread editor owns these TextKit objects.
        let (Some(editor_container), Some(editor_layout)) =
            (unsafe { view.textContainer() }, unsafe {
                view.layoutManager()
            })
        else {
            return;
        };
        let width = editor_container.size().width;
        if width <= 0.0 {
            return;
        }
        let (Some(font), Some(paragraph)) = (typing_font(view), view.defaultParagraphStyle())
        else {
            return;
        };
        let color = self
            .color
            .clone()
            .unwrap_or_else(NSColor::placeholderTextColor);
        let values: [&AnyObject; 3] = [&font, &color, &paragraph];
        // SAFETY: these are the typed AppKit values for these standard keys.
        let attributed = unsafe {
            let attributes = NSDictionary::from_slices(
                &[
                    NSFontAttributeName,
                    NSForegroundColorAttributeName,
                    NSParagraphStyleAttributeName,
                ],
                &values,
            );
            NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(),
                text,
                Some(&attributes),
            )
        };
        let storage = NSTextStorage::new();
        let layout = NSLayoutManager::new();
        let container =
            NSTextContainer::initWithSize(NSTextContainer::alloc(), NSSize::new(width, f64::MAX));
        container.setLineFragmentPadding(editor_container.lineFragmentPadding());
        container.setMaximumNumberOfLines(1);
        container.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        layout.setUsesFontLeading(editor_layout.usesFontLeading());
        layout.setBackgroundLayoutEnabled(false);
        layout.addTextContainer(&container);
        storage.addLayoutManager(&layout);
        storage.setAttributedString(&attributed);
        layout.ensureLayoutForTextContainer(&container);
        let glyphs = layout.glyphRangeForTextContainer(&container);
        // Stay in the view's drawing context and clip; no overlay or scroll offset.
        layout.drawGlyphsForGlyphRange_atPoint(glyphs, view.textContainerOrigin());
    }
}
