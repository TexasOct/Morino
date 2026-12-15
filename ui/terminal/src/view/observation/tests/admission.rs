use alacritty_terminal::term::TermMode;

use super::*;
use crate::view::protocol::Button;

fn queued_worker() -> (Worker, mpsc::Receiver<Admitted>) {
    let (sender, receiver) = mpsc::channel(COMMAND_QUEUE);
    let worker = Worker {
        sender,
        output: Arc::new(Mutex::new(Output::default())),
        meta: Arc::new(Mutex::new(Meta {
            custody_ready: true,
            source: (41, 7),
            ..Meta::default()
        })),
        stopped: Arc::new(AtomicBool::new(false)),
        mailbox: Mailbox::new(41),
        controller: TerminalController::start().unwrap(),
        display_active: Arc::new(AtomicBool::new(true)),
        refresh_display: Arc::new(AtomicBool::new(false)),
        mount: 41,
        generation: Cell::new(7),
        sequence: Cell::new(0),
        polled: RefCell::new(None),
    };
    (worker, receiver)
}

#[test]
fn large_queued_input_moves_its_owned_allocation_into_the_worker() {
    let (worker, mut receiver) = queued_worker();
    // Queue admission and worker dequeue must move, not deep-clone, the owned
    // large input. Compare allocation identity without depending on RSS noise.
    for (sequence, command) in [
        (1, Command::Text("x".repeat(protocol::MAX_TEXT))),
        (2, Command::Paste("y".repeat(protocol::MAX_TEXT))),
    ] {
        let allocation = match &command {
            Command::Text(text) | Command::Paste(text) => text.as_ptr(),
            _ => unreachable!(),
        };
        worker
            .submit(Event {
                mount: 41,
                generation: 7,
                sequence,
                stroke_revision: 0,
                command,
            })
            .unwrap();
        let admitted = receiver.try_recv().unwrap();
        let mut meta = worker.meta.lock_or_recover();
        meta.queued -= 1;
        meta.input_tail = None;
        let event = admitted.into_event();
        meta.queued_bytes -= payload_bytes(&event.command);
        let moved = match &event.command {
            Command::Text(text) | Command::Paste(text) => text.as_ptr(),
            _ => unreachable!(),
        };
        assert_eq!(moved, allocation);
    }
}

#[test]
fn queued_payload_bytes_are_bounded_independently_of_slots() {
    let (worker, mut receiver) = queued_worker();
    let event = |sequence, command| Event {
        mount: 41,
        generation: 7,
        sequence,
        stroke_revision: 0,
        command,
    };
    worker
        .submit(event(1, Command::Paste("x".repeat(protocol::MAX_PASTE))))
        .unwrap();
    assert!(
        worker
            .submit(event(2, Command::Text("not admitted".into())))
            .is_err()
    );
    // Byte pressure must not consume the original pointer release reserve.
    worker
        .submit(event(
            3,
            Command::Mouse {
                column: 0,
                row: 0,
                kind: protocol::MouseKind::Release,
                button: Some(Button::Left),
                shift: false,
                alt: false,
                control: false,
            },
        ))
        .unwrap();
    assert_eq!(std::iter::from_fn(|| receiver.try_recv().ok()).count(), 2);
}

#[test]
fn identical_pointer_bursts_merge_only_while_queued_and_without_crossing_barriers() {
    let (worker, mut receiver) = queued_worker();
    let motion = |sequence| Event {
        mount: 41,
        generation: 7,
        sequence,
        stroke_revision: 0,
        command: Command::Mouse {
            column: 2,
            row: 3,
            kind: protocol::MouseKind::Motion,
            button: Some(Button::Left),
            shift: false,
            alt: false,
            control: false,
        },
    };
    for sequence in 1..=256 {
        worker.submit(motion(sequence)).unwrap();
    }
    assert_eq!(worker.meta.lock_or_recover().queued, 1);
    worker
        .submit(Event {
            command: Command::Text("barrier".into()),
            ..motion(257)
        })
        .unwrap();
    worker.submit(motion(258)).unwrap();
    worker
        .submit(Event {
            command: Command::Select {
                start: (0, 0),
                end: (0, 2),
                block: false,
            },
            ..motion(259)
        })
        .unwrap();
    worker
        .submit(Event {
            command: Command::Select {
                start: (0, 0),
                end: (0, 2),
                block: false,
            },
            ..motion(260)
        })
        .unwrap();
    assert_eq!(std::iter::from_fn(|| receiver.try_recv().ok()).count(), 4);
}

#[test]
fn queued_wheel_burst_coalesces_without_overtaking_text_or_changing_route() {
    let (worker, mut receiver) = queued_worker();
    let wheel = |sequence, shift| Event {
        mount: 41,
        generation: 7,
        sequence,
        stroke_revision: 0,
        command: Command::Wheel {
            column: 2,
            row: 3,
            dx: 0.0,
            dy: 0.25,
            shift,
            alt: false,
            control: false,
        },
    };
    for sequence in 1..=256 {
        worker
            .submit(wheel(sequence, false))
            .expect("wheel burst stays bounded");
    }
    assert_eq!(worker.meta.lock_or_recover().queued, 4);
    worker
        .submit(Event {
            command: Command::Text("barrier".into()),
            ..wheel(257, false)
        })
        .unwrap();
    worker.submit(wheel(258, false)).unwrap();
    worker.submit(wheel(259, true)).unwrap();
    assert_eq!(worker.meta.lock_or_recover().queued, 7);
    worker.output.lock_or_recover().mode = TermMode::ALT_SCREEN.bits();
    worker.submit(wheel(260, true)).unwrap();
    assert_eq!(
        worker.meta.lock_or_recover().queued,
        8,
        "mode change fences merging"
    );
    let queued: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok())
        .map(|a| a.event.lock_or_recover().clone())
        .collect();
    assert_eq!(queued.len(), 8);
    let total: f64 = queued[..4]
        .iter()
        .map(|e| match e.command {
            Command::Wheel { dy, .. } => dy,
            _ => panic!("wheel tail changed kind"),
        })
        .sum();
    assert_eq!(total, 64.0, "fractional deltas are not lost");
    assert_eq!(queued[4].command, Command::Text("barrier".into()));
    assert!(matches!(
        queued[6].command,
        Command::Wheel { shift: true, .. }
    ));
}

#[test]
fn wheel_merge_preserves_direction_route_source_and_per_turn_bound() {
    let base = Event {
        mount: 41,
        generation: 7,
        sequence: 1,
        stroke_revision: 0,
        command: Command::Wheel {
            column: 2,
            row: 3,
            dx: 0.25,
            dy: 0.25,
            shift: false,
            alt: false,
            control: false,
        },
    };
    let mut alternatives = Vec::new();
    for field in 0..3 {
        let mut next = base.clone();
        match field {
            0 => next.mount += 1,
            1 => next.generation += 1,
            _ => next.stroke_revision += 1,
        }
        alternatives.push(next);
    }
    for field in 0..9 {
        let mut next = base.clone();
        let Command::Wheel {
            column,
            row,
            dx,
            dy,
            shift,
            alt,
            control,
        } = &mut next.command
        else {
            unreachable!()
        };
        match field {
            0 => *column += 1,
            1 => *row += 1,
            2 => *dx = -0.25,
            3 => *dy = -0.25,
            4 => *shift = true,
            5 => *alt = true,
            6 => *control = true,
            7 => *dx = 20.0,
            _ => *dy = 20.0,
        }
        alternatives.push(next);
    }
    for next in alternatives {
        let mut tail = base.clone();
        assert!(!merge_wheel(&mut tail, &next), "must not merge {next:?}");
        assert_eq!(tail, base, "refusal leaves original input unchanged");
    }
}

#[test]
fn saturated_input_reserves_release_capacity_without_bypassing_source_or_failure_fences() {
    // Deliberately no consumer: deterministic admission-only saturation.
    let (sender, mut receiver) = mpsc::channel(COMMAND_QUEUE);
    let worker = Worker {
        sender,
        output: Arc::new(Mutex::new(Output::default())),
        meta: Arc::new(Mutex::new(Meta {
            custody_ready: true,
            source: (41, 7),
            ..Meta::default()
        })),
        stopped: Arc::new(AtomicBool::new(false)),
        mailbox: Mailbox::new(41),
        controller: TerminalController::start().unwrap(),
        display_active: Arc::new(AtomicBool::new(true)),
        refresh_display: Arc::new(AtomicBool::new(false)),
        mount: 41,
        generation: Cell::new(7),
        sequence: Cell::new(0),
        polled: RefCell::new(None),
    };
    let event = |sequence, command| Event {
        mount: 41,
        generation: 7,
        sequence,
        stroke_revision: 0,
        command,
    };
    for sequence in 1..COMMAND_QUEUE as u64 {
        worker
            .submit(event(sequence, Command::Text("queued".into())))
            .unwrap();
    }
    assert_eq!(
        worker.submit(event(64, Command::Text("refused, never replayed".into()))),
        Err("Terminal input queue is full. Input was not sent.".into())
    );
    let release = event(
        65,
        Command::Mouse {
            column: 0,
            row: 0,
            kind: protocol::MouseKind::Release,
            button: Some(Button::Left),
            shift: false,
            alt: false,
            control: false,
        },
    );
    let mut wrong_mount = release.clone();
    wrong_mount.mount += 1;
    assert!(worker.submit(wrong_mount).is_err());
    let mut stale_generation = release.clone();
    stale_generation.generation -= 1;
    assert!(worker.submit(stale_generation).is_ok());
    let mut old_stroke = release.clone();
    old_stroke.stroke_revision = 1;
    assert!(worker.submit(old_stroke).is_err());
    assert_eq!(worker.meta.lock_or_recover().queued, 63);
    worker.submit(release.clone()).unwrap();
    worker.submit(release.clone()).unwrap(); // Duplicate cannot consume a slot.
    assert_eq!(worker.meta.lock_or_recover().queued, COMMAND_QUEUE);
    assert!(worker.output.lock_or_recover().failure.is_none());

    // A second distinct release cannot expand the bound or escape failure
    // reconciliation merely because it is a release.
    let mut extra_release = release;
    extra_release.sequence += 1;
    assert!(worker.submit(extra_release).is_err());
    let meta = worker.meta.lock_or_recover();
    assert_eq!(meta.queued, COMMAND_QUEUE);
    assert_eq!(meta.next_epoch, COMMAND_QUEUE as u64);
    assert_eq!(meta.cancel_through, meta.next_epoch);
    assert!(meta.paused.is_some());
    assert!(!meta.stroke.as_ref().unwrap().input_ready);
    drop(meta);
    assert_eq!(
        worker
            .output
            .lock_or_recover()
            .failure
            .as_ref()
            .unwrap()
            .message,
        "Pointer release was not admitted; local stroke reset required"
    );
    let queued: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
    assert_eq!(queued.len(), COMMAND_QUEUE);
    assert_eq!(queued.last().unwrap().event.lock_or_recover().sequence, 65);
    assert_eq!(queued.last().unwrap().epoch, COMMAND_QUEUE as u64);
    assert!(
        queued[..63]
            .iter()
            .all(|admitted| admitted.event.lock_or_recover().command
                == Command::Text("queued".into()))
    );
}
