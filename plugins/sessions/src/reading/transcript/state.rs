//! Reading-local disclosure retirement and follow intents. Neither owns source
//! data, native composer custody or scroll geometry restoration.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Duration,
};

use morino_ui_message::{
    rows::{RowId, TranscriptRow, find_row},
    view::Disclosures,
};
use nsh_core::prelude::*;

use super::ReadingSource;

/// Admit only an actually selected reading. Once visited, keep its mounted
/// selection/scroll owner until the complete source changes. Composer custody
/// alone must not warm a cold transcript.
pub fn admitted_source(
    source: Memo<Option<ReadingSource>>,
    visible: Memo<bool>,
) -> Memo<Option<ReadingSource>> {
    let admitted = RefCell::new(None);
    computed(move || {
        let current = source.get();
        let mut previous = admitted.borrow_mut();
        if *previous != current {
            *previous = None;
        }
        if visible.get() {
            *previous = current;
        }
        previous.clone()
    })
}

/// How long a hidden reading stays mounted before offloading its transcript
/// view tree to dormant state.
pub const DORMANT_GRACE: Duration = Duration::from_secs(5);

/// Admit a selected reading while visible, keep it warm across brief tab
/// switches (`grace`), and offload to dormant (`None`) once continuously hidden
/// past `grace` while a source change while hidden clears immediately.
pub fn admitted_source_with_dormancy(
    source: Memo<Option<ReadingSource>>,
    visible: Memo<bool>,
    grace: Duration,
) -> Memo<Option<ReadingSource>> {
    let admitted: Rc<RefCell<Option<ReadingSource>>> = Rc::new(RefCell::new(None));
    let last_source: Rc<RefCell<Option<ReadingSource>>> = Rc::new(RefCell::new(None));
    let dormant = signal(false);
    let ever_admitted = Rc::new(Cell::new(false));
    let timer: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> = Rc::new(RefCell::new(None));

    let cleanup_timer = timer.clone();
    cleanup(move || {
        if let Some(handle) = cleanup_timer.borrow_mut().take() {
            handle.cancel();
        }
    });

    let effect_ever = ever_admitted;
    let effect_timer = timer;
    let effect_last = last_source;
    effect(move || {
        let current = source.get();
        let is_visible = visible.get();

        if let Some(handle) = effect_timer.borrow_mut().take() {
            handle.cancel();
        }
        {
            let mut prev_src = effect_last.borrow_mut();
            if *prev_src != current {
                *prev_src = current.clone();
                effect_ever.set(false);
            }
        }

        if current.is_none() || is_visible {
            if is_visible && current.is_some() {
                effect_ever.set(true);
            } else if current.is_none() {
                effect_ever.set(false);
            }
            untracked(|| dormant.set(false));
        } else if effect_ever.get() {
            if grace.is_zero() {
                untracked(|| dormant.set(true));
            } else {
                untracked(|| dormant.set(false));
                let timer_slot = effect_timer.clone();
                let handle = set_timeout(grace, move || {
                    *timer_slot.borrow_mut() = None;
                    if !visible.get_untracked() {
                        untracked(|| dormant.set(true));
                    }
                });
                *effect_timer.borrow_mut() = Some(handle);
            }
        }
    });

    computed(move || {
        let current = source.get();
        let is_visible = visible.get();
        let is_dormant = dormant.get();
        let mut previous = admitted.borrow_mut();
        if *previous != current {
            *previous = None;
        }
        if is_visible {
            *previous = current;
        } else if is_dormant || grace.is_zero() {
            *previous = None;
        }
        previous.clone()
    })
}

pub(super) fn retire_disclosures(
    disclosures: Disclosures,
    rows: &[TranscriptRow],
    namespace: u64,
    previous: Option<u64>,
) {
    let keep = |id: RowId| {
        if previous.is_some_and(|old| old != namespace && id.namespace() == old) {
            return false;
        }
        id.namespace() != namespace || find_row(rows, id).is_some()
    };
    // Signal::update notifies even when retain removes nothing. Check outside
    // the mutation so ordinary transcript publications do not invalidate every
    // disclosure consumer. Do not subscribe the retirement effect to its map.
    if disclosures.with_untracked(|states| states.keys().all(|id| keep(*id))) {
        return;
    }
    untracked(|| disclosures.update(|states| states.retain(|id, _| keep(*id))));
}

pub(super) fn set_follow(
    intents: Signal<HashMap<ReadingSource, bool>>,
    source: ReadingSource,
    following: bool,
) {
    // Missing and explicit true differ: preserve the first recorded intent.
    // Repeated offsets on the same side of the threshold do not publish.
    if intents.with_untracked(|states| states.get(&source) == Some(&following)) {
        return;
    }
    untracked(|| {
        intents.update(|states| {
            states.insert(source, following);
        });
    });
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    use morino_api::{BackendId, SessionKey, WorkspaceKey};
    use morino_domain::{SessionId, session::message::MessageRole, workspace::WorkspaceId};
    use morino_ui_message::rows;
    use nsh_core::element::reactive::{Runtime, create_root};

    use super::*;
    use crate::test_transcript::projected_with_roles;

    fn source(name: &str) -> ReadingSource {
        (
            SessionKey {
                workspace: WorkspaceKey {
                    backend: BackendId::parse("reading-updates").unwrap(),
                    workspace: WorkspaceId::parse("workspace").unwrap(),
                },
                session: SessionId::new(name),
            },
            Some(1),
            Some(1),
        )
    }

    fn projected(namespace: u64) -> Vec<TranscriptRow> {
        projected_with_roles(namespace, [MessageRole::User, MessageRole::Assistant])
    }

    fn notifications<T: Clone + 'static>(value: Signal<T>) -> (Memo<()>, Rc<Cell<usize>>) {
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        // Force a dependent read after each publication: root-construction user
        // effects otherwise coalesce the whole test into one scheduling round.
        let dependent = computed(move || {
            value.with(|_| observed.set(observed.get() + 1));
        });
        dependent.get_untracked();
        (dependent, count)
    }

    #[test]
    fn cold_reading_waits_for_visibility_and_visited_source_survives_parking() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let a = source("a");
            let b = source("b");
            let current = signal(Some(a.clone()));
            let visible = signal(false);
            let admitted = admitted_source(
                computed(move || current.get()),
                computed(move || visible.get()),
            );
            assert_eq!(admitted.get_untracked(), None);
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(a.clone()));
            visible.set(false);
            assert_eq!(admitted.get_untracked(), Some(a.clone()));
            current.set(Some(b.clone()));
            assert_eq!(
                admitted.get_untracked(),
                None,
                "a parked replacement is cold"
            );
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(b.clone()));
            let mut reopened = b;
            reopened.1 = Some(2);
            visible.set(false);
            current.set(Some(reopened.clone()));
            assert_eq!(
                admitted.get_untracked(),
                None,
                "incarnation is part of admission"
            );
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(reopened.clone()));
            visible.set(false);
            reopened.2 = Some(2);
            current.set(Some(reopened.clone()));
            assert_eq!(
                admitted.get_untracked(),
                None,
                "namespace is part of admission"
            );
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(reopened));
            current.set(None);
            assert_eq!(admitted.get_untracked(), None);
        });
        owner.dispose();
    }

    #[test]
    fn unchanged_reading_cleanup_does_not_notify_disclosures() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let current = projected(rows::next_namespace()).remove(0);
            let inactive = projected(rows::next_namespace()).remove(0);
            let disclosures = signal(HashMap::from([(current.id, false), (inactive.id, true)]));
            let (dependent, count) = notifications(disclosures);
            let before = count.get();
            for _ in 0..1000 {
                retire_disclosures(
                    disclosures,
                    std::slice::from_ref(&current),
                    current.id.namespace(),
                    Some(current.id.namespace()),
                );
                dependent.get_untracked();
            }
            assert_eq!(
                count.get() - before,
                0,
                "unchanged cleanup propagated updates"
            );
            assert_eq!(disclosures.with_untracked(HashMap::len), 2);
        });
        owner.dispose();
    }

    #[test]
    fn cleanup_retires_only_missing_current_and_replaced_namespace() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let namespace = rows::next_namespace();
            let mut current_rows = projected(namespace);
            assert_eq!(current_rows.len(), 2);
            let missing = current_rows.pop().unwrap();
            let current = current_rows.pop().unwrap();
            let replaced = projected(rows::next_namespace()).remove(0);
            let inactive = projected(rows::next_namespace()).remove(0);
            let disclosures = signal(HashMap::from([
                (current.id, false),
                (missing.id, true),
                (replaced.id, true),
                (inactive.id, false),
            ]));
            let (dependent, count) = notifications(disclosures);
            let before = count.get();
            retire_disclosures(
                disclosures,
                std::slice::from_ref(&current),
                namespace,
                Some(replaced.id.namespace()),
            );
            dependent.get_untracked();
            assert_eq!(count.get() - before, 1);
            disclosures.with_untracked(|states| {
                assert_eq!(states.len(), 2);
                assert_eq!(states.get(&current.id), Some(&false));
                assert_eq!(states.get(&inactive.id), Some(&false));
            });
        });
        owner.dispose();
    }

    #[test]
    fn follow_intents_notify_only_on_first_insert_and_threshold_crossings() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let current = source("current");
            let inactive = source("inactive");
            let intents = signal(HashMap::from([(inactive.clone(), false)]));
            let (dependent, count) = notifications(intents);
            let before = count.get();
            // First explicit true remains recorded even though missing means follow.
            set_follow(intents, current.clone(), true);
            dependent.get_untracked();
            for _ in 0..1000 {
                set_follow(intents, current.clone(), true);
                dependent.get_untracked();
            }
            set_follow(intents, current.clone(), false);
            dependent.get_untracked();
            for _ in 0..1000 {
                set_follow(intents, current.clone(), false);
                dependent.get_untracked();
            }
            set_follow(intents, current.clone(), true);
            dependent.get_untracked();
            assert_eq!(count.get() - before, 3, "equal intents propagated updates");
            assert_eq!(
                intents.with_untracked(|states| states.get(&inactive).copied()),
                Some(false)
            );
        });
        owner.dispose();
    }

    #[test]
    fn dormant_zero_grace_unmounts_on_hide_and_restores_on_show() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let a = source("a");
            let b = source("b");
            let current = signal(Some(a.clone()));
            let visible = signal(false);
            let admitted = admitted_source_with_dormancy(
                computed(move || current.get()),
                computed(move || visible.get()),
                Duration::ZERO,
            );
            assert_eq!(admitted.get_untracked(), None);
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(a.clone()));
            visible.set(false);
            assert_eq!(
                admitted.get_untracked(),
                None,
                "zero grace should immediately offload when hidden"
            );
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(a));
            visible.set(false);
            current.set(Some(b.clone()));
            assert_eq!(admitted.get_untracked(), None);
            visible.set(true);
            assert_eq!(admitted.get_untracked(), Some(b));
        });
        owner.dispose();
    }

    #[test]
    fn dormant_nonzero_grace_keeps_mounted_before_deadline_and_cancels_on_reshow() {
        use nsh_core::{ApproxTextEngine, Core, MountItem, Size, element::Root, prelude::*};

        thread_local! {
            static HARNESS_ADMITTED: RefCell<Option<Rc<RefCell<Option<ReadingSource>>>>> =
                const { RefCell::new(None) };
        }

        #[component]
        fn DormancyHarness() -> impl IntoElement {
            let src = source("dormant-timer");
            let current = signal(Some(src));
            let visible = signal(false);
            let admitted = admitted_source_with_dormancy(
                computed(move || current.get()),
                computed(move || visible.get()),
                Duration::from_millis(30),
            );
            let observed: Rc<RefCell<Option<ReadingSource>>> = Rc::new(RefCell::new(None));
            let record = observed.clone();
            effect(move || {
                *record.borrow_mut() = admitted.get();
            });
            HARNESS_ADMITTED.with(|slot| *slot.borrow_mut() = Some(observed));
            view()
                .flex_col()
                .w_full()
                .h_full()
                .child(
                    nsh_base::button()
                        .accessibility_label("Show reading")
                        .on_press(move || visible.set(true)),
                )
                .child(
                    nsh_base::button()
                        .accessibility_label("Hide reading")
                        .on_press(move || visible.set(false)),
                )
        }

        let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(300.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<DormancyHarness>(|| ()));
        core.run_component_tasks();

        let mut show_btn = None;
        let mut hide_btn = None;
        for item in core.commit().unwrap().items {
            if let MountItem::ViewProps { id, props } = item {
                match props.accessibility.label.as_deref() {
                    Some("Show reading") => show_btn = Some(id),
                    Some("Hide reading") => hide_btn = Some(id),
                    _ => {}
                }
            }
        }
        let observed = HARNESS_ADMITTED.with(|slot| slot.borrow_mut().take().unwrap());
        let expected = source("dormant-timer");

        assert_eq!(*observed.borrow(), None);
        assert!(core.component_event(
            show_btn.unwrap(),
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        core.run_component_tasks();
        let _ = core.commit();
        assert_eq!(*observed.borrow(), Some(expected.clone()));

        // Hide briefly, then re-show before deadline: timer cancels and reading stays mounted.
        assert!(core.component_event(
            hide_btn.unwrap(),
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        core.run_component_tasks();
        let _ = core.commit();
        assert_eq!(
            *observed.borrow(),
            Some(expected.clone()),
            "reading stays warm during grace window"
        );
        assert!(core.component_event(
            show_btn.unwrap(),
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        core.run_component_tasks();
        let _ = core.commit();
        std::thread::sleep(Duration::from_millis(50));
        core.run_component_tasks();
        let _ = core.commit();
        assert_eq!(
            *observed.borrow(),
            Some(expected.clone()),
            "cancelled timer must not drop visible reading"
        );

        // Hide past grace deadline: offloads to None, then restores when visible again.
        assert!(core.component_event(
            hide_btn.unwrap(),
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        core.run_component_tasks();
        let _ = core.commit();
        assert_eq!(*observed.borrow(), Some(expected.clone()));
        std::thread::sleep(Duration::from_millis(60));
        core.run_component_tasks();
        let _ = core.commit();
        assert_eq!(
            *observed.borrow(),
            None,
            "expired grace must offload hidden reading"
        );
        assert!(core.component_event(
            show_btn.unwrap(),
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        core.run_component_tasks();
        let _ = core.commit();
        assert_eq!(*observed.borrow(), Some(expected));
    }
}
