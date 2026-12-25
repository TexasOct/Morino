//! Reactive notification event bridge exported as `MorinoNotifications`.

use std::{collections::VecDeque, sync::Mutex};

use nsh_core::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

static SENDER: Mutex<Option<UnboundedSender<(String, String)>>> = Mutex::new(None);
static QUEUE: Mutex<VecDeque<(String, String)>> = Mutex::new(VecDeque::new());

/// One notification event delivered to the TSX toast stack.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct NotificationEvent {
    pub seq: u32,
    pub message: Option<String>,
    pub level: Option<String>,
}

/// Publishes one notification event to the TSX host (or queues it until start).
pub fn publish(message: String, level: String) {
    if message.is_empty() {
        return;
    }
    if let Some(sender) = SENDER.lock().ok().and_then(|slot| slot.clone()) {
        let _ = sender.send((message, level));
    } else if let Ok(mut queue) = QUEUE.lock() {
        queue.push_back((message, level));
    }
}

/// Notification bridge used by the TSX shell and Rust error paths.
#[module]
pub struct MorinoNotifications;

#[module]
impl MorinoNotifications {
    /// Starts the notification stream and flushes queued events.
    pub fn start(_cx: &mut ModuleCx) -> Signal<NotificationEvent> {
        let state = global::<NotificationEvent>();
        state.set(NotificationEvent::default());
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
        if let Ok(mut slot) = SENDER.lock() {
            *slot = Some(sender.clone());
        }
        if let Ok(mut queue) = QUEUE.lock() {
            while let Some((message, level)) = queue.pop_front() {
                let _ = sender.send((message, level));
            }
        }
        spawn(async move {
            while let Some((message, level)) = receiver.recv().await {
                state.update(|event| {
                    event.seq = event.seq.wrapping_add(1);
                    event.message = Some(message);
                    event.level = Some(level);
                });
            }
        });
        state
    }

    /// Publishes a notification event from TSX or native code.
    pub fn publish(message: String, level: String) -> bool {
        publish(message, level);
        true
    }
}
