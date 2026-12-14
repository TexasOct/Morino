use std::{cell::Cell, collections::HashMap};

use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size, element::Root,
};

use super::*;

thread_local! {
    static HANDOFFS: Cell<usize> = const { Cell::new(0) };
    static GIVEBACKS: Cell<usize> = const { Cell::new(0) };
}

mod popup;

#[component]
fn Fixture() -> impl IntoElement {
    let owner = Occlusion::install();
    provide_context(KeyboardRelease {
        take: std::rc::Rc::new(|| {
            HANDOFFS.with(|count| count.set(count.get() + 1));
        }),
        give_back: std::rc::Rc::new(|| {
            GIVEBACKS.with(|count| count.set(count.get() + 1));
        }),
    });
    let open = signal(false);
    let mounted = signal(true);
    let modal_open = signal(false);
    view()
        .child(text(move || format!("blocked:{}", owner.blocked())))
        .child(text(move || format!("leases:{}", owner.0.get())))
        .child(
            nsh_base::button()
                .accessibility_label("modal open")
                .on_press(move || modal_open.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("modal close")
                .on_press(move || modal_open.set(false)),
        )
        .child(when(
            move || modal_open.get(),
            || {
                modal();
            },
        ))
        .child(
            nsh_base::button()
                .accessibility_label("open")
                .on_press(move || open.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("close")
                .on_press(move || open.set(false)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("unmount")
                .on_press(move || mounted.set(false)),
        )
        .child(when(
            move || mounted.get(),
            move || {
                menu()
                    .open(move || open.get())
                    .popup_class("transition-opacity duration-200")
                    .popup_ending_class("opacity-0")
                    .child(nsh_base::menu_item().child(text("Action")))
            },
        ))
}

struct Harness {
    core: Core<ApproxTextEngine>,
    labels: HashMap<String, NodeId>,
    blocked: bool,
    leases: usize,
    exit: String,
}
impl Harness {
    fn new() -> Self {
        Self::with_root(&Root::new::<Fixture>(|| ()))
    }
    fn with_root(root: &Root) -> Self {
        Self::with_motion(root, false)
    }
    fn with_motion(root: &Root, reduce_motion: bool) -> Self {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(600.0), Points(400.0)));
        core.set_environment(Environment {
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            reduce_motion,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(root);
        let mut app = Self {
            core,
            labels: HashMap::new(),
            blocked: false,
            leases: 0,
            exit: String::new(),
        };
        app.settle();
        app
    }
    fn settle(&mut self) {
        for _ in 0..24 {
            let mut events = vec![];
            self.core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => self.core.component_layout(host, id, &listener, frame),
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        self.core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            self.core.run_component_tasks();
            if let Some(batch) = self.core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(label) = props.accessibility.label {
                                self.labels.insert(label.to_string(), id);
                            }
                        }
                        MountItem::Text { text, .. } if text.text.starts_with("blocked:") => {
                            self.blocked = text.text == "blocked:true"
                        }
                        MountItem::Text { text, .. } if text.text.starts_with("exit:") => {
                            self.exit = text.text.clone();
                        }
                        MountItem::Text { text, .. } if text.text.starts_with("leases:") => {
                            self.leases = text.text[7..].parse().unwrap()
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    fn press(&mut self, label: &str) {
        assert!(self.core.component_event(
            self.labels[label],
            EventKind::Press,
            &EventPayload::None
        ));
        self.settle();
    }
}
#[test]
fn actual_menu_content_acquires_before_open_and_releases_on_owner_unmount() {
    let mut app = Harness::new();
    assert!(!app.blocked);
    app.press("open");
    assert!(app.blocked);
    app.press("unmount");
    assert!(!app.blocked);
}
#[test]
fn menu_open_hands_the_keyboard_back_from_native_editors() {
    let mut app = Harness::new();
    assert_eq!(HANDOFFS.with(Cell::get), 0);
    app.press("open");
    assert_eq!(HANDOFFS.with(Cell::get), 1);
}
#[test]
fn menu_close_gives_the_keyboard_back_only_when_nothing_else_covers() {
    let mut app = Harness::new();
    app.press("open");
    app.press("modal open");
    assert_eq!(GIVEBACKS.with(Cell::get), 0);
    // The menu's content is gone, but the modal still covers the surface.
    app.press("unmount");
    assert_eq!(GIVEBACKS.with(Cell::get), 0);
    app.press("modal close");
    assert_eq!(GIVEBACKS.with(Cell::get), 1);
    assert!(!app.blocked);
}
#[test]
fn reopen_during_exit_keeps_content_custody_and_root_teardown_is_safe() {
    let mut app = Harness::new();
    app.press("open");
    assert!(app.blocked);
    app.press("close"); // content remains mounted throughout the exit animation
    assert!(app.blocked);
    assert_eq!(app.leases, 1);
    app.press("open");
    assert!(app.blocked);
    assert_eq!(app.leases, 1);
    drop(app);
}

#[test]
fn desktop_exit_retains_lease_until_animation_and_nested_modal_complete() {
    use std::time::{Duration, SystemTime};
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut app = Harness::new();
    app.press("open");
    app.press("modal open");
    assert_eq!(app.leases, 2);
    app.press("close");
    assert_eq!(app.leases, 2);
    clock.advance_to(clock.now() + Duration::from_millis(100));
    app.settle();
    assert_eq!(
        app.leases, 2,
        "native host stays blocked throughout menu exit"
    );
    clock.advance_to(clock.now() + Duration::from_millis(150));
    app.settle();
    assert_eq!(app.leases, 1, "only nested modal custody remains");
    assert!(app.blocked);
    app.press("modal close");
    assert_eq!(app.leases, 0);
    assert!(!app.blocked);
}

#[test]
fn separate_window_contexts_and_late_lease_drop_cannot_leak_or_panic() {
    use nsh_core::element::reactive::{Runtime, create_root};
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (first_owner, (first, lease)) = create_root(|| {
        let owner = Occlusion::install();
        let lease = Lease::new();
        lease.set(true);
        (owner, lease)
    });
    let (second_owner, second) = create_root(Occlusion::install);
    assert!(first.blocked());
    assert!(!second.blocked());
    first_owner.dispose();
    assert!(!first.blocked());
    lease.set(false);
    drop(lease);
    second_owner.dispose();
}

#[test]
fn outstanding_region_handles_can_drop_after_the_reactive_runtime() {
    use nsh_core::element::reactive::{Runtime, create_root};
    let lease = {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (_, lease) = create_root(|| {
            Occlusion::install();
            let revisions = signal(0_usize);
            provide_context(CoverageObserver(Rc::new(move |_, _| {
                revisions.update(|revision| *revision += 1);
            })));
            let lease = Lease::new();
            lease.set(true);
            lease
        });
        lease
    };
    // An outstanding measurement future can retain this handle past engine
    // shutdown. Signals/observers belong to the now-destroyed runtime.
    drop(lease);
}

#[test]
fn regional_coverage_never_promotes_unmeasured_views_to_full_window_modals() {
    use std::{cell::RefCell, collections::HashMap};

    use nsh_core::element::reactive::{Runtime, create_root};
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let regions = Rc::new(RefCell::new(HashMap::new()));
    let published = regions.clone();
    let (owner, (focus, region, modal, menu)) = create_root(|| {
        let focus = Occlusion::install();
        provide_context(CoverageObserver(Rc::new(move |id, region| {
            if let Some(region) = region {
                published.borrow_mut().insert(id, region);
            } else {
                published.borrow_mut().remove(&id);
            }
        })));
        let region = Lease::coverage_only();
        let modal = Lease::new();
        let menu = Lease::make(use_context::<CoverageObserver>(), false);
        (focus, region, modal, menu)
    });
    region.set(true);
    assert!(
        regions.borrow().is_empty(),
        "unmeasured splitter/toast is not a modal"
    );
    assert!(
        !focus.blocked(),
        "a permanent splitter must not block all focus"
    );
    region.set_region(Some([10., 20., 90., 30.]));
    assert_eq!(
        regions.borrow().values().copied().collect::<Vec<_>>(),
        vec![Some([10., 20., 90., 30.])]
    );
    menu.set(true);
    assert!(focus.blocked());
    assert_eq!(
        regions.borrow().len(),
        1,
        "menu has no full-window fallback before positioning"
    );
    menu.set_region(Some([40., 50., 100., 80.]));
    assert_eq!(regions.borrow().len(), 2);
    modal.set(true);
    assert_eq!(regions.borrow().values().filter(|r| r.is_none()).count(), 1);
    modal.set(false);
    menu.set(false);
    assert!(!focus.blocked());
    assert_eq!(regions.borrow().len(), 1);
    owner.dispose();
    assert!(
        regions.borrow().is_empty(),
        "owner teardown releases every region"
    );
    drop((region, modal, menu));
}
