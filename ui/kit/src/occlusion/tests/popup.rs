//! Correlation uses committed lifecycle AND the exact released lease.
use std::time::{Duration, SystemTime};

use super::*;

#[component]
fn PopupFixture() -> impl IntoElement {
    let owner = Occlusion::install();
    let popup = Popup::new();
    let open = signal(false);
    let mounted = signal(true);
    let witness = signal(None::<PopupExit>);
    let opening = popup.clone();
    let closing = popup.clone();
    let capturing = popup.clone();
    let canceling = popup.clone();
    let other = Lease::new();
    view()
        .child(text(move || format!("blocked:{}", owner.blocked())))
        .child(text(move || format!("leases:{}", owner.0.get())))
        .child(text(move || {
            witness.with(|w| match w.as_ref().map(PopupExit::state) {
                None => "exit:none",
                Some(ExitState::Waiting) => "exit:waiting",
                Some(ExitState::Released) => "exit:released",
                Some(ExitState::Canceled) => "exit:canceled",
            })
        }))
        .child(
            nsh_base::button()
                .accessibility_label("open")
                .on_press(move || {
                    opening.open_change(true);
                    open.set(true);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("close")
                .on_press(move || {
                    closing.open_change(false);
                    open.set(false);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("capture")
                .on_press(move || {
                    witness.set(capturing.exit());
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("cancel")
                .on_press(move || {
                    canceling.canceled();
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("transient overlay")
                .on_press(move || {
                    // The acquisition fence must catch this even in one reactive batch.
                    batch(|| {
                        other.set(true);
                        other.set(false);
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("unmount")
                .on_press(move || mounted.set(false)),
        )
        .child(when(
            move || mounted.get(),
            move || {
                popup
                    .menu()
                    .open(move || Some(open.get()))
                    .child(nsh_base::menu_item().child(text("Action")))
            },
        ))
}
fn app() -> Harness {
    Harness::with_root(&Root::new::<PopupFixture>(|| ()))
}

#[test]
fn matching_close_waits_for_animated_lease_release_and_reopen_revokes_old_witness() {
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = app();
    app.press("capture");
    assert_eq!(
        app.exit, "exit:none",
        "uncommitted opening cannot arm a handoff"
    );
    app.press("open");
    clock.advance_to(clock.now() + Duration::from_millis(180));
    app.settle();
    clock.advance_to(clock.now() + Duration::from_millis(180));
    app.settle();
    app.press("capture");
    assert_eq!(app.exit, "exit:waiting");
    app.press("close");
    clock.advance_to(clock.now() + Duration::from_millis(50));
    app.settle();
    assert_eq!(app.exit, "exit:waiting");
    assert!(app.blocked);
    clock.advance_to(clock.now() + Duration::from_millis(150));
    app.settle();
    assert_eq!(app.exit, "exit:released");
    assert!(!app.blocked);
    app.press("open");
    assert_eq!(app.exit, "exit:canceled");
    app.press("capture");
    app.press("close");
    app.press("open");
    assert_eq!(
        app.exit, "exit:canceled",
        "reopen during exit never inherits the command"
    );
    assert_eq!(app.leases, 1);
}
#[test]
fn reduced_motion_releases_the_popup_without_waiting_for_an_exit() {
    let root = Root::new::<PopupFixture>(|| ());
    let mut app = Harness::with_motion(&root, true);
    app.press("open");
    app.press("capture");
    assert_eq!(app.exit, "exit:waiting");
    app.press("close");
    assert_eq!(app.exit, "exit:released");
    assert!(!app.blocked);
}

#[test]
fn cancellation_transient_foreign_acquisition_and_owner_loss_never_release_a_command() {
    for command in ["cancel", "transient overlay", "unmount"] {
        let mut app = app();
        app.press("open");
        app.press("capture");
        app.press(command);
        assert_ne!(app.exit, "exit:released");
        if command != "unmount" {
            assert_eq!(app.exit, "exit:canceled");
        }
    }
}
