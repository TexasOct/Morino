use nsh_core::element::reactive::{Runtime, create_root};

use super::*;

type Drag = TabDrag<u8, &'static str, (f32, f32)>;

fn run(test: impl FnOnce(Drag)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| test(Drag::new()));
    owner.dispose();
}

fn point(x: f32, y: f32) -> Point<Points> {
    Point::new(Points(x), Points(y))
}

fn measurements() -> Measurements<u8, &'static str> {
    Measurements {
        origin: (100.0, 80.0),
        tabs: MeasuredTabs::default(),
    }
}

#[test]
fn header_uses_measured_widths_host_order_and_exact_keys() {
    let tabs = MeasuredTabs(vec![
        (1, "long", 60.0, 160.0),
        (2, "short", 40.0, 50.0),
        (1, "short", -10.0, 40.0),
        (1, "overlap", 210.0, 70.0),
    ]);
    let order = ["unmounted", "short", "overlap", "long"];
    let hit = |x| tabs.insertion_at(&1, &order, x);
    assert_eq!(
        hit(0.0),
        Some(HeaderInsertion {
            index: 1,
            marker: -10.0
        })
    );
    assert_eq!(
        hit(10.0),
        Some(HeaderInsertion {
            index: 2,
            marker: 30.0
        })
    );
    assert_eq!(hit(40.0), None, "gap or foreign tab is not a drop slot");
    assert_eq!(
        hit(140.0),
        Some(HeaderInsertion {
            index: 4,
            marker: 220.0
        })
    );
    assert_eq!(
        hit(215.0),
        Some(HeaderInsertion {
            index: 2,
            marker: 210.0
        })
    );
}

#[test]
fn delayed_release_is_terminal_and_commits_its_own_local_decision_once() {
    run(|drag| {
        let delivered = Rc::new(RefCell::new(Vec::new()));
        let observed = delivered.clone();
        let active = drag.active();
        let preview = drag.preview();
        let nonce = drag
            .begin_flight(
                DragSession::new(
                    || true,
                    |at, _| Some(at),
                    move |decision| {
                        assert!(!active.get());
                        assert_eq!(preview.get(), None);
                        observed.borrow_mut().push(decision);
                    },
                ),
                point(105.0, 90.0),
            )
            .unwrap();
        drag.moved(point(270.0, 200.0), false);
        drag.moved(point(303.0, 225.0), true);
        drag.moved(point(400.0, 400.0), false);
        assert_eq!(preview.get(), None);
        assert!(delivered.borrow().is_empty());
        drag.measured(nonce, measurements());
        drag.measured(nonce, measurements());
        assert_eq!(*delivered.borrow(), vec![(203.0, 145.0)]);
    });
}

#[test]
fn obsolete_success_or_failure_cannot_publish_into_a_replacement_flight() {
    run(|drag| {
        let start = || {
            drag.begin_flight(
                DragSession::new(|| true, |at, _| Some(at), |_| panic!("unexpected commit")),
                point(101.0, 82.0),
            )
            .unwrap()
        };
        let old = start();
        drag.moved(point(200.0, 200.0), true);
        drag.cancel();
        let current = start();
        drag.measured(old, measurements());
        drag.measurement_failed(old);
        assert!(drag.active().get());
        assert_eq!(drag.preview().get(), None);
        drag.measured(current, measurements());
        assert_eq!(drag.preview().get(), Some((1.0, 2.0)));
        drag.cancel();
        let failed = start();
        drag.moved(point(200.0, 200.0), true);
        drag.measurement_failed(failed);
        assert!(!drag.active().get());
        assert_eq!(drag.preview().get(), None);
    });
}
