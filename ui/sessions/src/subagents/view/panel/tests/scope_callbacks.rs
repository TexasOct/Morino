//! Migrated scope-callback regression: real mounted Press handlers and queued
//! callbacks must name the current selection, not the first mounted session.
use super::*;

type CapturedCallback = (Panel, Identity, u64);
thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

#[component]
fn ScopeFixture() -> impl IntoElement {
    let source = signal(None::<Source>);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only();
    SOURCE.with(|slot| *slot.borrow_mut() = Some(source));
    let panel = Panel::bind(computed(move || source.get()), copy);
    PANEL.with(|slot| *slot.borrow_mut() = Some(panel));
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(button().accessibility_label("Fixture step").on_press(|| {
            STEP.with(|slot| {
                let step = slot.borrow_mut().take();
                if let Some(step) = step {
                    step();
                }
            });
        }))
        .child(panel.element(
            computed(|| false),
            Rc::new(|request, intent| {
                INTENTS.with(|slot| slot.borrow_mut().push((request, intent)));
                Ok(())
            }),
            copy,
        ))
}

fn mounted() -> Mounted {
    INTENTS.with(|slot| slot.borrow_mut().clear());
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ScopeFixture>(|| ()));
    let mut ui = Mounted {
        core,
        labels: HashMap::new(),
        texts: HashMap::new(),
        states: HashMap::new(),
    };
    ui.commit();
    ui
}

fn capture(ui: &mut Mounted) -> CapturedCallback {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    ui.update(move || {
        let panel = PANEL.with(|slot| slot.borrow().unwrap());
        let row = panel.rows.get().into_iter().find(|row| row.branch).unwrap();
        *output.borrow_mut() = Some((panel, row.identity, row.generation));
    });
    result.take().unwrap()
}

fn assert_working_branch(ui: &mut Mounted) -> NodeId {
    let id = ui.target("Collapse Workflow");
    assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
    ui.press("Collapse Workflow");
    assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
    ui.press("Expand Workflow");
    assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
    assert_eq!(ui.target("Collapse Workflow"), id);
    id
}

fn reject_old(ui: &mut Mounted, node: NodeId, old: CapturedCallback) {
    assert!(
        !ui.core
            .component_event(node, EventKind::Press, &EventPayload::None)
    );
    ui.update(move || {
        let (panel, identity, generation) = old;
        panel.toggle(&identity, generation);
        panel.select(&identity, generation);
        assert!(panel.disclosure.get().collapsed.is_empty());
        assert_ne!(panel.selected.get().as_ref(), Some(&identity));
    });
    assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
}

#[test]
fn new_scope_callbacks_work_after_initial_selection_navigation_and_return() {
    let mut ui = mounted();
    assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
    ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
    let first_a = assert_working_branch(&mut ui);
    let queued_a = capture(&mut ui);
    ui.update(|| change_source(|source| source.scope.session.session = SessionId::new("B")));
    let b = assert_working_branch(&mut ui);
    assert_ne!(first_a, b);
    reject_old(&mut ui, first_a, queued_a.clone());
    let queued_b = capture(&mut ui);
    ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
    let returned_a = assert_working_branch(&mut ui);
    assert_ne!(returned_a, first_a);
    assert_ne!(returned_a, b);
    reject_old(&mut ui, b, queued_b);
    reject_old(&mut ui, first_a, queued_a);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn epoch_and_incarnation_replacements_reject_old_callbacks_but_revision_retains_disclosure() {
    let mut ui = mounted();
    ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
    let mut prior = assert_working_branch(&mut ui);
    for incarnation in [false, true] {
        let queued = capture(&mut ui);
        ui.update(move || {
            change_source(|source| {
                if incarnation {
                    source.scope.incarnation = Some(99);
                } else {
                    source.scope.service.as_mut().unwrap().epoch += 1;
                }
            })
        });
        let current = assert_working_branch(&mut ui);
        assert_ne!(current, prior);
        reject_old(&mut ui, prior, queued);
        prior = current;
    }
    ui.press("Collapse Workflow");
    assert_eq!(ui.target("Expand Workflow"), prior);
    ui.update(|| {
        change_source(|source| {
            Arc::make_mut(source.view.observed.as_mut().unwrap()).revision += 1;
        })
    });
    assert_eq!(ui.target("Expand Workflow"), prior);
    assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
    ui.press("Expand Workflow");
    assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}
