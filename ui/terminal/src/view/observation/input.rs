//! Native command encoding for one observation.
//!
//! Admitted events become exactly one controller operation: PTY bytes, a
//! resize, a selection or a pointer report. Only the still-queued tail this
//! module itself produced may merge, and every write is bounded before it is
//! handed to the controller.

use alacritty_terminal::term::TermMode;

use super::{Admission, TURN};
use crate::{
    controller::{AppliedResult, OperationId, TerminalController},
    input::{Button as PointerButton, Cell as PointerCell, Key, Modifiers, MouseReport},
    runtime::TerminalSize,
    view::protocol::{self, Button, Command, Event},
};

/// One write is split at this size so a large paste still observes frames.
const WRITE_LIMIT: usize = 16 << 10;
/// Largest single wheel delta routed to the emulator, in lines.
const WHEEL_STEPS: i32 = 20;

pub(super) fn payload_bytes(command: &Command) -> usize {
    match command {
        Command::Text(text) | Command::Paste(text) | Command::Error(text) => text.len(),
        Command::PasteLocalImage { mime, path } => mime.len() + path.len(),
        Command::Key { key, character, .. } => {
            key.len() + character.as_ref().map_or(0, String::len)
        }
        _ => 0,
    }
}

pub(super) fn merge_tail(tail: &mut Event, next: &Event) -> bool {
    if (tail.mount, tail.generation, tail.stroke_revision)
        != (next.mount, next.generation, next.stroke_revision)
    {
        return false;
    }
    // Do not discard paths, button transitions, modifier changes or changed
    // selection endpoints. Only identical still-queued samples are redundant.
    if matches!(
        tail.command,
        Command::Mouse {
            kind: protocol::MouseKind::Motion,
            ..
        } | Command::Select { .. }
    ) && tail.command == next.command
    {
        return true;
    }
    merge_wheel(tail, next)
}

/// Combine only adjacent wheel turns with identical routing facts. Bound the
/// total to one normal wheel turn; reversals and input/mode boundaries stay FIFO.
/// Never touch an operation the worker has already taken (original IO custody).
pub(super) fn merge_wheel(tail: &mut Event, next: &Event) -> bool {
    if (tail.mount, tail.generation, tail.stroke_revision)
        != (next.mount, next.generation, next.stroke_revision)
    {
        return false;
    }
    match (&mut tail.command, &next.command) {
        (
            Command::Wheel {
                column,
                row,
                dx,
                dy,
                shift,
                alt,
                control,
            },
            Command::Wheel {
                column: nc,
                row: nr,
                dx: nx,
                dy: ny,
                shift: ns,
                alt: na,
                control: nt,
            },
        ) if (*column, *row, *shift, *alt, *control) == (*nc, *nr, *ns, *na, *nt) => {
            let compatible = |a: f64, b: f64| {
                (a == 0.0 || b == 0.0 || a.signum() == b.signum())
                    && a.abs() <= f64::from(WHEEL_STEPS)
                    && b.abs() <= f64::from(WHEEL_STEPS)
                    && (a + b).abs() <= f64::from(WHEEL_STEPS)
            };
            if !compatible(*dx, *nx) || !compatible(*dy, *ny) {
                return false;
            }
            *dx += nx;
            *dy += ny;
            true
        }
        _ => false,
    }
}

/// Apply one admitted native command through the controller. No IO happens here:
/// the controller owns the bounded worker queues.
pub(super) async fn apply(
    operations: &mut Operations<'_>,
    admission: &mut Admission,
    event: Event,
    mode: TermMode,
) -> Result<(), String> {
    let controller = operations.controller;
    let id = operations.id;
    match event.command {
        Command::Dispose | Command::StrokeAck { .. } => Ok(()),
        Command::Clear => {
            operations
                .completed(operations.controller.clear(operations.id)?)
                .await
        }
        Command::Text(text) => operations.write(text.into_bytes()).await,
        Command::Paste(text) => {
            let bytes = crate::input::encode_paste(mode, &text);
            operations.write(bytes).await
        }
        Command::PasteLocalImage { mime, path } => {
            let Some(bytes) = crate::image_paste::read_bounded(std::path::Path::new(&path)) else {
                return Ok(());
            };
            let rx = controller.stage_image(mime, bytes)?;
            let staged = rx
                .await
                .map_err(|_| "Image staging task stopped before replying".to_owned())?;
            let quoted = match staged {
                Ok(remote_path) => crate::image_paste::quote_remote(&remote_path),
                Err(error) if error.code == octarium_api::ErrorCode::Unsupported => {
                    crate::image_paste::quote(std::path::Path::new(&path))
                }
                Err(_) => return Ok(()),
            };
            let bytes = crate::input::encode_paste(mode, &quoted);
            operations.write(bytes).await
        }
        Command::Key {
            key,
            shift,
            alt,
            control,
            platform,
            character,
        } => {
            let key = match key.as_str() {
                "ArrowUp" => Key::Up,
                "ArrowDown" => Key::Down,
                "ArrowLeft" => Key::Left,
                "ArrowRight" => Key::Right,
                "Enter" => Key::Enter,
                "Tab" => Key::Tab,
                "Escape" => Key::Escape,
                "Backspace" => Key::Backspace,
                "Delete" => Key::Delete,
                "Insert" => Key::Insert,
                "Home" => Key::Home,
                "End" => Key::End,
                "PageUp" => Key::PageUp,
                "PageDown" => Key::PageDown,
                name if name
                    .strip_prefix('F')
                    .is_some_and(|number| number.parse::<u8>().is_ok()) =>
                {
                    Key::Function(key[1..].parse().expect("checked function key"))
                }
                _ => Key::Text(&key),
            };
            let modifiers = Modifiers::new(shift, alt, control, platform);
            match crate::input::encode_key(mode, key, modifiers, character.as_deref()) {
                Some(bytes) => operations.write(bytes).await,
                // Unmapped keys are not an IO failure and must not cancel input.
                None => Ok(()),
            }
        }
        Command::Mouse {
            column,
            row,
            kind,
            button,
            shift,
            alt,
            control,
        } => {
            pointer(
                operations,
                admission,
                mode,
                PointerInput {
                    cell: PointerCell::new(column, row),
                    kind,
                    button,
                    modifiers: Modifiers::new(shift, alt, control, false),
                },
            )
            .await
        }
        Command::Wheel {
            column,
            row,
            dx,
            dy,
            shift,
            alt,
            control,
        } => {
            wheel(
                operations,
                admission,
                mode,
                PointerCell::new(column, row),
                [dx, dy],
                Modifiers::new(shift, alt, control, false),
            )
            .await
        }
        Command::Select { start, end, block } => {
            operations
                .completed(controller.select(id, start, end, block)?)
                .await
        }
        Command::Resize {
            rows,
            columns,
            width,
            height,
        } => {
            let size = TerminalSize {
                rows,
                columns,
                cell_width: width,
                cell_height: height,
            };
            if admission.last_size == Some(size) {
                return Ok(());
            }
            let result = operations.completed(controller.resize(id, size)?).await;
            if result.is_ok() {
                admission.last_size = Some(size);
            }
            result
        }
        Command::Error(error) => Err(error),
    }
}

/// One native pointer event, already clamped to the grid.
struct PointerInput {
    cell: PointerCell,
    kind: protocol::MouseKind,
    button: Option<Button>,
    modifiers: Modifiers,
}

/// Terminal mouse reporting. A captured stroke is settled before the current
/// Shift/tracking decision, so holding Shift mid-stroke cannot swallow its
/// release; coordinates outside the grid are clamped by the native view.
async fn pointer(
    operations: &mut Operations<'_>,
    admission: &mut Admission,
    mode: TermMode,
    input: PointerInput,
) -> Result<(), String> {
    let PointerInput {
        cell,
        kind,
        button,
        modifiers,
    } = input;
    let button = button.map(|button| match button {
        Button::Left => PointerButton::Left,
        Button::Middle => PointerButton::Middle,
        Button::Right => PointerButton::Right,
    });
    let captured = admission.captured;
    let tracking = mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift();
    if !tracking && captured.is_none() {
        // Without tracking a press starts a local selection, reported as Select.
        return Ok(());
    }
    let report = match kind {
        protocol::MouseKind::Press => match (tracking, captured, button) {
            (true, None, Some(button)) => {
                admission.captured = Some(button);
                MouseReport::Press(button)
            }
            _ => return Ok(()),
        },
        protocol::MouseKind::Release => match (captured, button) {
            (Some(captured), Some(button)) if captured == button => {
                admission.captured = None;
                MouseReport::Release(button)
            }
            _ => return Ok(()),
        },
        protocol::MouseKind::Motion => {
            if !(mode.contains(TermMode::MOUSE_MOTION)
                || (mode.contains(TermMode::MOUSE_DRAG) && captured.is_some()))
            {
                return Ok(());
            }
            MouseReport::Motion(captured)
        }
    };
    match crate::input::encode_mouse(mode, cell, report, modifiers) {
        Some(bytes) => {
            // Synchronous controller rejection is known not sent. Once admitted,
            // an Err/disconnect is conservatively Unknown, not remotely Released.
            let effect = match report {
                MouseReport::Press(button) => crate::controller::PointerEffect::Press(button),
                MouseReport::Release(button) => crate::controller::PointerEffect::Release(button),
                _ => crate::controller::PointerEffect::Motion,
            };
            let receipt = operations
                .controller
                .write_pointer(operations.id, effect, bytes)?;
            let result = operations.completed(receipt).await;
            admission.refresh_remote();
            result
        }
        None => Err("Pointer report cannot be encoded for this terminal".into()),
    }
}

/// Wheel routing: Shift always scrolls the local display and never enters the
/// alternate-screen key fallback. Tracking keeps priority otherwise.
async fn wheel(
    operations: &mut Operations<'_>,
    admission: &mut Admission,
    mode: TermMode,
    cell: PointerCell,
    delta: [f64; 2],
    modifiers: Modifiers,
) -> Result<(), String> {
    let controller = operations.controller;
    let id = operations.id;
    let mut steps = [0i32; 2];
    for axis in 0..2 {
        let total = admission.remainder[axis] + delta[axis];
        let whole = total.trunc();
        admission.remainder[axis] = total - whole;
        steps[axis] = whole.clamp(-20.0, 20.0) as i32;
    }
    if steps == [0, 0] {
        return Ok(());
    }
    if modifiers.shift() {
        return operations.completed(controller.scroll(id, steps[1])?).await;
    }
    if mode.intersects(TermMode::MOUSE_MODE) {
        let bytes = crate::input::encode_mouse_wheel(mode, cell, steps, modifiers);
        return operations.write(bytes).await;
    }
    if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
        // Alternate scroll reuses the terminal's own key encoding, never a guess.
        let count = steps[1].unsigned_abs().min(WHEEL_STEPS as u32) as usize;
        if count == 0 {
            return Ok(());
        }
        let key = if steps[1] > 0 { Key::Up } else { Key::Down };
        let Some(bytes) = crate::input::encode_key(mode, key, modifiers, None) else {
            return Err("Alternate scroll cannot be encoded for this terminal".into());
        };
        // One bounded payload and original receipt, not a synchronous transport
        // round-trip for every arrow in a high-resolution wheel turn.
        return operations.write(bytes.repeat(count)).await;
    }
    operations.completed(controller.scroll(id, steps[1])?).await
}

/// Exactly one original operation in flight. Waiting never prevents output
/// observation, but never dequeues, retries or reorders later input either.
pub(super) struct Operations<'a> {
    pub(super) controller: &'a TerminalController,
    pub(super) id: OperationId,
    pub(super) progress: &'a mut (dyn FnMut() + Send),
}

impl Operations<'_> {
    async fn write(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        if bytes.is_empty() {
            return Err("Empty terminal input was not sent".into());
        }
        for chunk in bytes.chunks(WRITE_LIMIT) {
            self.completed(self.controller.write(self.id, chunk.to_vec())?)
                .await?;
            (self.progress)();
        }
        Ok(())
    }

    async fn completed(&mut self, mut receipt: AppliedResult) -> Result<(), String> {
        let applied = loop {
            match tokio::time::timeout(TURN, receipt.recv()).await {
                Ok(Some(applied)) => break applied,
                Err(_) => (self.progress)(),
                Ok(None) => {
                    return Err("Terminal operation outcome is unknown: receipt disconnected; do not replay".into());
                }
            }
        };
        if applied.id != self.id {
            return Err(
                "Terminal operation receipt belongs to another source; do not replay".into(),
            );
        }
        applied.result
    }
}
