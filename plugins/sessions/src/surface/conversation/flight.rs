//! Composer-to-transcript send feedback.
//!
//! A prompt's user row is laid out in its final transcript slot on its first
//! commit; only its drawn offset animates. A send therefore never hides or
//! delays a message, and the host signals live on the window state so a
//! retained row observes the send that armed it.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use morino_api::{SessionKey, commands::PromptMode};
use morino_ui_message::view::SendFlightHost;
use nsh_core::prelude::*;

use crate::window::SessionComposerHost;

/// Frames a prompted rise is kept armed for, after which the next user row is
/// no longer treated as its subject. A send whose row never lands (a refused
/// delivery, a detached reading) must not animate an unrelated message.
const FLIGHT_GRACE_FRAMES: usize = 240;

/// One session's observed send counters. Keyed by the session the row belongs
/// to, so switching tabs can never compare one session's count with another's.
#[derive(Default, Clone, Copy)]
struct Track {
    confirmed: Option<u64>,
    pending: bool,
    armed: bool,
}

/// What one observation decided for this commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    /// Nothing to change.
    Idle,
    /// A prompt left the composer: the next user row may rise into place.
    Arm,
    /// The send ended without a prompt row of ours: stop expecting one.
    Disarm,
}

/// Pure send-tracking so the transition rules are testable without a window.
fn decide(track: &mut Track, observed: Observation) -> Decision {
    let Observation {
        pending,
        confirmed,
        prompt,
        visible,
    } = observed;
    if !visible {
        // A hidden reading never animates, and its counters must not look like
        // news when it comes back.
        track.confirmed = Some(confirmed);
        track.pending = false;
        let was_armed = std::mem::replace(&mut track.armed, false);
        return if was_armed {
            Decision::Disarm
        } else {
            Decision::Idle
        };
    }
    let Some(previous) = track.confirmed else {
        track.confirmed = Some(confirmed);
        track.pending = pending;
        track.armed = pending && prompt;
        return if track.armed {
            Decision::Arm
        } else {
            Decision::Idle
        };
    };
    let was_pending = track.pending;
    track.confirmed = Some(confirmed);
    track.pending = pending;
    if confirmed > previous {
        // A cursor that moves without an armed prompt is a restored or rebuilt
        // counter, not a send this reading watched leave the composer.
        let was_armed = std::mem::replace(&mut track.armed, false);
        return if was_armed {
            Decision::Arm
        } else {
            Decision::Disarm
        };
    }
    if !pending {
        if was_pending && std::mem::replace(&mut track.armed, false) {
            return Decision::Disarm;
        }
        return Decision::Idle;
    }
    if !was_pending && prompt {
        track.armed = true;
        return Decision::Arm;
    }
    Decision::Idle
}

#[derive(Clone, Copy)]
struct Observation {
    pending: bool,
    confirmed: u64,
    prompt: bool,
    visible: bool,
}

fn clear_expectation(flag: &Rc<Cell<bool>>, expiry: &Rc<RefCell<Option<Spawned<()>>>>) {
    if let Some(handle) = expiry.borrow_mut().take() {
        handle.cancel();
    }
    if flag.get() {
        flag.set(false);
    }
}

/// Observe the active session's composer. `host` is window state, so rows
/// mounted by earlier commits read the same flag this observer updates.
pub(super) fn observe(
    host: SendFlightHost,
    hosts: Memo<Vec<SessionComposerHost>>,
    session_key: Memo<Option<SessionKey>>,
    reading_visible: Memo<bool>,
) {
    let tracks: RefCell<HashMap<SessionKey, Track>> = RefCell::default();
    let shown: RefCell<Option<SessionKey>> = RefCell::default();
    let expiry: Rc<RefCell<Option<Spawned<()>>>> = Rc::default();
    let cleanup_expiry = expiry.clone();
    cleanup(move || {
        if let Some(handle) = cleanup_expiry.borrow_mut().take() {
            handle.cancel();
        }
    });
    effect(move || {
        let flag = &host.expecting_fresh_user;
        let visible = reading_visible.get();
        let active_key = session_key.get();
        let shown_key = visible.then(|| active_key.clone()).flatten();
        // Leaving (or hiding) the reading drops any pending expectation: coming
        // back to a session that kept a draft is not a send.
        let left = {
            let mut slot = shown.borrow_mut();
            if *slot == shown_key {
                false
            } else {
                *slot = shown_key;
                true
            }
        };
        if left {
            clear_expectation(flag, &expiry);
        }
        let Some(active_key) = active_key else {
            return;
        };
        let current_host = hosts.with(|list| {
            list.iter()
                .find(|item| item.id.key == active_key && item.live())
                .cloned()
        });
        let Some(current_host) = current_host else {
            clear_expectation(flag, &expiry);
            return;
        };
        let composer = &current_host.composer;
        let pending = composer.send_pending();
        let Some(row) = composer.current().get() else {
            // The row is momentarily unpublished (a workspace switch, a retired
            // host). Keep its counters; nothing is a send while it is missing.
            return;
        };
        let observed = Observation {
            pending,
            confirmed: row.composer.confirmed_sends,
            prompt: row.composer.mode == Some(PromptMode::Prompt),
            visible,
        };
        let decision = {
            let mut tracks = tracks.borrow_mut();
            let track = tracks.entry(active_key).or_default();
            decide(track, observed)
        };
        match decision {
            Decision::Arm => {
                if !flag.replace(true) {
                    if let Some(handle) = expiry.borrow_mut().take() {
                        handle.cancel();
                    }
                    let flag = flag.clone();
                    let slot = expiry.clone();
                    *slot.borrow_mut() = Some(spawn(async move {
                        for _ in 0..FLIGHT_GRACE_FRAMES {
                            nsh_core::element::next_frame().await;
                            if !flag.get() {
                                return;
                            }
                        }
                        flag.set(false);
                    }));
                }
            }
            Decision::Disarm => clear_expectation(flag, &expiry),
            Decision::Idle => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(pending: bool, confirmed: u64, prompt: bool, visible: bool) -> Observation {
        Observation {
            pending,
            confirmed,
            prompt,
            visible,
        }
    }

    #[test]
    fn a_prompt_send_arms_once_and_keeps_expecting_through_confirmation() {
        let mut track = Track::default();
        // First sight of the row establishes its counter.
        assert_eq!(
            decide(&mut track, observation(false, 3, true, true)),
            Decision::Idle
        );
        // The draft leaves the composer as a prompt.
        assert_eq!(
            decide(&mut track, observation(true, 3, true, true)),
            Decision::Arm
        );
        // Confirmation keeps expecting: the row may land after the receipt.
        assert_eq!(
            decide(&mut track, observation(false, 4, true, true)),
            Decision::Arm
        );
        assert!(!track.armed);
    }

    #[test]
    fn a_cancelled_or_queued_send_never_arms_the_rise() {
        let mut track = Track::default();
        decide(&mut track, observation(false, 0, true, true));
        // Follow-up and steering sends go to the queue, not to the transcript.
        assert_eq!(
            decide(&mut track, observation(true, 0, false, true)),
            Decision::Idle
        );
        assert_eq!(
            decide(&mut track, observation(false, 1, false, true)),
            Decision::Disarm
        );
        // A prompt that ends pending without a receipt.
        assert_eq!(
            decide(&mut track, observation(true, 1, true, true)),
            Decision::Arm
        );
        assert_eq!(
            decide(&mut track, observation(false, 1, true, true)),
            Decision::Disarm
        );
    }

    #[test]
    fn switching_away_and_back_with_a_draft_never_arms() {
        let mut track = Track::default();
        decide(&mut track, observation(false, 2, true, true));
        // Another tab: hidden readings drop the expectation and rebase.
        assert_eq!(
            decide(&mut track, observation(false, 2, true, false)),
            Decision::Idle
        );
        // Back with the same counter and an unsent draft.
        assert_eq!(
            decide(&mut track, observation(false, 2, true, true)),
            Decision::Idle
        );
        // A counter that moved while hidden is restored state, not a send.
        assert_eq!(
            decide(&mut track, observation(false, 5, true, true)),
            Decision::Disarm
        );
    }
}
