//! Pointer, wheel and clipboard input of the retained native grid.
//!
//! The view only reports what the user did: every command leaves through
//! `State::emit`, and terminal protocol encoding stays on the engine side.

use alacritty_terminal::term::TermMode;
use objc2::{AnyThread, DefinedClass, rc::Retained};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSCursor, NSEvent, NSEventModifierFlags, NSPasteboard,
    NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF,
    NSView,
};
use objc2_foundation::{NSData, NSDictionary, NSPoint, NSURL};
use octarium_ui_terminal::image_paste;
use octarium_ui_terminal::view::protocol::{self, Button, Command, MouseKind};

use super::Grid;

impl Grid {
    /// Explicit file links are app navigation; bare paths require Command.
    /// Modified selection and a captured PTY stroke keep their own route.
    pub(super) fn file_click(
        &self,
        event: &NSEvent,
    ) -> Option<octarium_ui_terminal::view::links::Click> {
        self.file_hit(event.locationInWindow(), event.modifierFlags())
    }

    fn file_hit(
        &self,
        location: NSPoint,
        flags: NSEventModifierFlags,
    ) -> Option<octarium_ui_terminal::view::links::Click> {
        use octarium_ui_terminal::view::{links, mailbox::Notice};
        let state = self.ivars();
        if state.retired.get()
            || !state.display_active.get()
            || !state.file_navigation.get()
            || self.pointer_reset_pending()
            || !state.marked.borrow().is_empty()
            || state.pressed.get().is_some()
            || flags.intersects(
                NSEventModifierFlags::Shift
                    | NSEventModifierFlags::Option
                    | NSEventModifierFlags::Control,
            )
        {
            return None;
        }
        let allow_plain_path = flags.contains(NSEventModifierFlags::Command);
        let frame = state.frame.borrow();
        let frame = frame.as_ref()?;
        if !allow_plain_path && frame.links.is_empty() {
            return None;
        }
        let point = self.convertPoint_fromView(location, None);
        let (row, column) = self.cell_at(point)?;
        let target = links::target(frame, row, column, allow_plain_path)?;
        Some(links::Click {
            notice: Notice::of(frame),
            row,
            column,
            allow_plain_path,
            original: links::original(&target).to_owned(),
        })
    }

    pub(super) fn take_file_press(&self) -> Option<octarium_ui_terminal::view::links::Click> {
        let press = self.ivars().file_press.borrow_mut().take();
        if press.is_some() {
            self.setNeedsDisplay(true);
        }
        press
    }

    pub(super) fn update_link_cursor(
        &self,
        location: NSPoint,
        flags: NSEventModifierFlags,
    ) -> bool {
        if !self.ivars().file_stroke.get() && self.file_hit(location, flags).is_some() {
            self.ivars().link_cursor.set(true);
            NSCursor::pointingHandCursor().set();
            true
        } else {
            self.clear_link_cursor();
            false
        }
    }

    pub(super) fn clear_link_cursor(&self) {
        if self.ivars().link_cursor.replace(false)
            && Retained::as_ptr(&NSCursor::currentCursor())
                == Retained::as_ptr(&NSCursor::pointingHandCursor())
        {
            NSCursor::arrowCursor().set();
        }
    }

    // A cursor update after keyboard modifiers or new output must not paint
    // through a sibling native view covering the grid.
    pub(super) fn refresh_link_cursor(&self, flags: NSEventModifierFlags) {
        if let Some(window) = self.window().filter(|window| window.isKeyWindow()) {
            let location = window.mouseLocationOutsideOfEventStream();
            if window
                .contentView()
                .and_then(|root| root.hitTest(location))
                .is_some_and(|hit| std::ptr::eq(&*hit, self.as_ref() as &NSView))
            {
                self.update_link_cursor(location, flags);
                return;
            }
        }
        self.clear_link_cursor();
    }

    fn pointer_reset_pending(&self) -> bool {
        self.ivars()
            .stroke_reset
            .borrow()
            .as_ref()
            .is_some_and(|reset| {
                !reset.input_ready
                    && self.ivars().facts.borrow().as_ref().is_some_and(|frame| {
                        frame.mount == reset.mount && frame.generation == reset.generation
                    })
            })
    }

    pub(super) fn pointer(&self, event: &NSEvent, kind: MouseKind, button: Option<Button>) {
        if self.ivars().file_stroke.get() || self.pointer_reset_pending() {
            return; // A captured file stroke or pending reset owns the pointer lane.
        }
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let flags = event.modifierFlags();
        let shift = flags.contains(NSEventModifierFlags::Shift);
        let mode = self
            .ivars()
            .facts
            .borrow()
            .as_ref()
            .map_or(TermMode::empty(), |frame| frame.mode());
        let captured = self.ivars().pressed.get();
        if matches!(kind, MouseKind::Press) && captured.is_some() {
            return; // Single-button stroke: a second press cannot replace it.
        }
        if matches!(kind, MouseKind::Release) && captured != button {
            return;
        }
        let release = matches!(kind, MouseKind::Release) && captured.is_some();
        let tracking = mode.intersects(TermMode::MOUSE_MODE) && !shift;
        // A stroke that began inside keeps reporting even when it left the grid.
        let cell = self.cell_at(point).or_else(|| {
            if captured.is_some() {
                self.clamped_cell(point)
            } else {
                None
            }
        });
        let Some((row, column)) = cell else {
            return;
        };
        if release || tracking || (captured.is_some() && matches!(kind, MouseKind::Motion)) {
            let reported = match kind {
                MouseKind::Press => button,
                MouseKind::Release => captured,
                MouseKind::Motion => {
                    if !(mode.contains(TermMode::MOUSE_MOTION)
                        || (mode.contains(TermMode::MOUSE_DRAG) && captured.is_some()))
                    {
                        return;
                    }
                    captured
                }
            };
            let emitted = self.ivars().emit(Command::Mouse {
                column,
                row: row as u16,
                kind,
                button: reported,
                shift,
                alt: flags.contains(NSEventModifierFlags::Option),
                control: flags.contains(NSEventModifierFlags::Control),
            });
            if emitted.is_some() {
                match kind {
                    MouseKind::Press => self.ivars().pressed.set(button),
                    MouseKind::Release => self.ivars().pressed.set(None),
                    MouseKind::Motion => {}
                }
            }
            return;
        }
        if button != Some(Button::Left) {
            return;
        }
        // The emulator owns the selection: the view reports buffer endpoints.
        let offset = self
            .ivars()
            .facts
            .borrow()
            .as_ref()
            .map_or(0, |frame| frame.offset);
        let line = row - offset as i64;
        let Ok(line) = i32::try_from(line) else {
            return;
        };
        match kind {
            MouseKind::Press => {
                self.ivars().anchor.set(Some((i64::from(line), column)));
                self.ivars().emit(Command::Select {
                    start: (line, column),
                    end: (line, column),
                    block: flags.contains(NSEventModifierFlags::Option),
                });
            }
            MouseKind::Motion => {
                let Some((anchor_line, anchor_column)) = self.ivars().anchor.get() else {
                    return;
                };
                let Ok(anchor_line) = i32::try_from(anchor_line) else {
                    return;
                };
                self.ivars().emit(Command::Select {
                    start: (anchor_line, anchor_column),
                    end: (line, column),
                    block: flags.contains(NSEventModifierFlags::Option),
                });
            }
            MouseKind::Release => {}
        }
        self.setNeedsDisplay(true);
    }

    /// A viewport cell clamped into the grid for a stroke that left the view.
    fn clamped_cell(&self, point: NSPoint) -> Option<(i64, u16)> {
        let (_, width, height) = self.metrics();
        let frame = self.ivars().facts.borrow();
        let frame = frame.as_ref()?;
        self.content().cell(
            (point.x, point.y),
            (width, height),
            (frame.rows, frame.columns),
            true,
        )
    }

    pub(super) fn scroll_event(&self, event: &NSEvent) {
        let (_, width, height) = self.metrics();
        if height <= 0.0 || width <= 0.0 {
            return;
        }
        let points = if event.hasPreciseScrollingDeltas() {
            [event.scrollingDeltaX(), event.scrollingDeltaY()]
        } else {
            [
                event.scrollingDeltaX() * width,
                event.scrollingDeltaY() * height,
            ]
        };
        // Fractional accumulation is the engine's job; the view reports cell units.
        let delta = [points[0] / width, points[1] / height];
        if delta == [0.0, 0.0] {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let point = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
        let Some((row, column)) = self.cell_at(point) else {
            return;
        };
        let flags = event.modifierFlags();
        self.ivars().emit(Command::Wheel {
            column,
            row: row as u16,
            dx: delta[0],
            dy: delta[1],
            shift: flags.contains(NSEventModifierFlags::Shift),
            alt: flags.contains(NSEventModifierFlags::Option),
            control: flags.contains(NSEventModifierFlags::Control),
        });
    }

    /// An image first, then file URLs, then text. Encoding with the terminal's
    /// paste mode stays on the engine side, where the requested mode is
    /// authoritative.
    ///
    /// Order matters for images: a screenshot arrives as image data, but an image
    /// app often offers only a file URL under a path with spaces (for example
    /// `.../Application Support/<app>/clipboard/file.png`), and that same URL also
    /// appears as pasteboard text. Pasting that text unchanged makes a program
    /// split the path at the space, so an image is always pasted as one copy in
    /// this terminal's own directory, whose name needs no quoting at all.
    pub(super) fn paste(&self) {
        let board = NSPasteboard::generalPasteboard();
        if let Some(path) = image_path(&board) {
            let mime = image_paste::mime_for_path(&path)
                .unwrap_or("image/png")
                .to_owned();
            let path_text = path.to_string_lossy().into_owned();
            if path_text.len() <= 4096 {
                self.ivars().emit(Command::PasteLocalImage {
                    mime,
                    path: path_text,
                });
            } else {
                objc2_app_kit::NSBeep();
            }
            return;
        }
        if let Some(text) = file_urls(&board).filter(|paths| !paths.is_empty()) {
            self.paste_text(text.join("\n"));
            return;
        }
        if let Some(text) = board
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|text| text.to_string())
            .filter(|text| !text.is_empty())
        {
            self.paste_text(text);
        }
    }

    fn paste_text(&self, text: String) {
        if text.len() > protocol::MAX_PASTE {
            // Reject atomically without cancelling already admitted input.
            objc2_app_kit::NSBeep();
            return;
        }
        self.ivars().emit(Command::Paste(text));
    }
}

/// One quoted path per line for every file URL on the pasteboard.
pub(super) fn file_urls(board: &NSPasteboard) -> Option<Vec<String>> {
    Some(
        file_paths(board)?
            .iter()
            .map(|path| image_paste::quote(path))
            .collect(),
    )
}

/// Every file URL path on the pasteboard, decoded.
pub(super) fn file_paths(board: &NSPasteboard) -> Option<Vec<std::path::PathBuf>> {
    let mut paths = Vec::new();
    for item in board.pasteboardItems()?.iter() {
        let Some(url) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) else {
            continue;
        };
        let Some(url) = NSURL::URLWithString(&url) else {
            continue;
        };
        let Some(path) = url.path() else { continue };
        paths.push(std::path::PathBuf::from(path.to_string()));
    }
    Some(paths)
}

/// An image on the pasteboard as one file in this terminal's own directory.
///
/// Image data is written as it arrived; an image *file* is copied, so the pasted
/// path has no spaces or quotes and does not depend on another app's cache.
fn image_path(board: &NSPasteboard) -> Option<std::path::PathBuf> {
    if let Some(source) = file_paths(board)?
        .into_iter()
        .find(|path| image_paste::is_image(path))
    {
        return image_paste::copy_from(&source, std::time::SystemTime::now());
    }
    let data = image_data(board)?;
    image_paste::write(&data.to_vec(), std::time::SystemTime::now())
}

/// PNG when the pasteboard already has it, otherwise the one conversion from
/// TIFF. Decoding never happens here: the file keeps the encoded bytes.
pub(super) fn image_data(board: &NSPasteboard) -> Option<Retained<NSData>> {
    if let Some(data) = board.dataForType(unsafe { NSPasteboardTypePNG }) {
        return Some(data);
    }
    let tiff = board.dataForType(unsafe { NSPasteboardTypeTIFF })?;
    let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff)?;
    unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
}
