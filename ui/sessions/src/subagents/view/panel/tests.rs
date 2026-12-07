//! Headless view checks; canonical child reading remains covered by its owner.
mod scope_callbacks;
use std::{cell::RefCell, collections::HashMap, sync::Arc};

use nsh_base::button;
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, element::Root,
};
use octarium_api::identity::{BackendId, RuntimeLease, WorkspaceKey};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_ui_window::{PageId, Registry, Surface};

use super::*;
use crate::subagents::{
    view::{SUBAGENTS_DRAWER, SubagentsDrawerPage},
    view_model::{InspectionScope, InspectionView},
};

type Step = Box<dyn FnOnce()>;
thread_local! {
    static SOURCE: RefCell<Option<Signal<Option<Source>>>> = const { RefCell::new(None) };
    static COMPOSING: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
    static COPY: RefCell<Option<Signal<Rc<RefCell<I18n>>>>> = const { RefCell::new(None) };
    static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
    static INTENTS: RefCell<Vec<(u64, InspectionIntent)>> = const { RefCell::new(Vec::new()) };
}

fn source() -> Source {
    let backend = BackendId::parse("test").unwrap();
    let session = SessionKey {
        workspace: WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("test").unwrap(),
        },
        session: SessionId("owner".into()),
    };
    let service = ServiceId { backend, epoch: 1 };
    let target = serde_json::json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"child","epoch":"epoch"});
    let inventory = serde_json::from_value(serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "observationCompanion":{"version":1,"ownerSessionUuid":"owner","epoch":"epoch"},
        "omitted":{"runs":2,"children":1,"byteLimitExceeded":false},
        "runs":[{"id":"workflow","kind":"workflow","label":"Workflow","state":"running","children":[
            {"id":"child","kind":"step","label":"Child","state":"running","observationTarget":target}]}]
    })).unwrap();
    let observed = serde_json::from_value(serde_json::json!({
        "kind":"octarium.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "inventoryMode":"full-tree-companion","coverage":{"complete":false,"modes":[],"limitations":[]},
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"child"},
            "kind":"agent","label":"Child","state":"running","freshness":"live"}]
    })).unwrap();
    Source {
        scope: Scope {
            request: 7,
            runtime: Some(3),
            service: Some(service.clone()),
            session: session.clone(),
            incarnation: Some(5),
        },
        connected: true,
        view: SubagentsView {
            connected: true,
            inventory: Some(Arc::new(inventory)),
            observed: Some(Arc::new(observed)),
            inspection: InspectionView {
                enabled: true,
                generation: 11,
                scope: Some(InspectionScope {
                    connection: 7,
                    lease: RuntimeLease {
                        service,
                        session,
                        generation: 3,
                    },
                    incarnation: 5,
                }),
                ..Default::default()
            },
            ..Default::default()
        },
    }
}

#[component]
fn Fixture() -> impl IntoElement {
    let source = signal(Some(source()));
    let composing = signal(false);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    SOURCE.with(|slot| *slot.borrow_mut() = Some(source));
    COMPOSING.with(|slot| *slot.borrow_mut() = Some(composing));
    COPY.with(|slot| *slot.borrow_mut() = Some(copy));

    let source = computed(move || source.get());
    let composing = computed(move || composing.get());
    let visible = computed(|| true);
    let mut pages = Registry::default();
    pages
        .register(Surface::Drawer, move || SubagentsDrawerPage {
            source,
            visible,
            composing,
            inspect: Rc::new(|request, intent| {
                INTENTS.with(|slot| slot.borrow_mut().push((request, intent)));
                Ok(())
            }),
            copy: copy.read_only(),
        })
        .unwrap();
    let id = PageId("octarium.subagents/browser");
    assert_eq!(
        pages.descriptor(Surface::Drawer, id),
        Some(SUBAGENTS_DRAWER)
    );

    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(button().accessibility_label("Fixture step").on_press(|| {
            STEP.with(|slot| {
                if let Some(step) = slot.borrow_mut().take() {
                    step();
                }
            });
        }))
        .child(pages.mount(Surface::Drawer, id).unwrap())
}

struct Mounted {
    core: Core<ApproxTextEngine>,
    labels: HashMap<NodeId, String>,
    texts: HashMap<NodeId, String>,
    states: HashMap<NodeId, nsh_core::AccessibilityState>,
}
impl Mounted {
    fn new() -> Self {
        INTENTS.with(|slot| slot.borrow_mut().clear());
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(800.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut result = Self {
            core,
            labels: HashMap::new(),
            texts: HashMap::new(),
            states: HashMap::new(),
        };
        result.commit();
        result
    }
    fn commit(&mut self) {
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        self.states.insert(id, props.accessibility.state);
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::AccessibilityLabel { id, label } => {
                        if let Some(label) = label {
                            self.labels.insert(id, label.to_string());
                        } else {
                            self.labels.remove(&id);
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.clone());
                    }
                    MountItem::Delete { id } => {
                        self.labels.remove(&id);
                        self.texts.remove(&id);
                        self.states.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn target(&self, label: &str) -> NodeId {
        *self
            .labels
            .iter()
            .find(|(_, value)| value.as_str() == label)
            .unwrap_or_else(|| panic!("missing label {label}; labels: {:?}", self.labels))
            .0
    }
    fn press(&mut self, label: &str) {
        let target = self.target(label);
        let _ = self
            .core
            .component_event(target, EventKind::Press, &EventPayload::None);
        self.commit();
    }
    fn update(&mut self, step: impl FnOnce() + 'static) {
        STEP.with(|slot| *slot.borrow_mut() = Some(Box::new(step)));
        self.press("Fixture step");
    }
    fn has(&self, value: &str) -> bool {
        self.texts.values().any(|text| text.contains(value))
    }
}

fn change_source(change: impl FnOnce(&mut Source)) {
    SOURCE.with(|slot| {
        slot.borrow()
            .unwrap()
            .update(|source| change(source.as_mut().unwrap()))
    });
}

#[test]
fn availability_is_not_hidden_by_the_details_disclosure() {
    let mut ui = Mounted::new();
    let mut i18n = I18n::new(SupportedLocale::EnUs);
    assert_eq!(ui.states[&ui.target("Diagnostics")].expanded, Some(false));
    ui.update(|| change_source(|source| source.connected = false));
    assert!(ui.has(&i18n.tr(MessageId::SubagentsDisconnected, &[])));
    ui.update(|| {
        change_source(|source| {
            source.connected = true;
            source.view.observed = None;
            source.view.protocol_error = Some("exact protocol detail".into());
            source.view.history_error = Some("exact history detail".into());
        })
    });
    for id in [
        MessageId::SubagentsSnapshotUnavailable,
        MessageId::SubagentsProtocolUnavailable,
        MessageId::SubagentsHistoryUnavailable,
    ] {
        assert!(ui.has(&i18n.tr(id, &[])));
    }
    assert!(!ui.has(&i18n.tr(MessageId::SubagentsEmptyTitle, &[])));
    ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(Some(source()))));
    assert!(!ui.has(&i18n.tr(MessageId::SubagentsProtocolUnavailable, &[])));
    assert!(!ui.has(&i18n.tr(MessageId::SubagentsDisconnected, &[])));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn known_healthy_empty_is_distinct_from_unknown_and_failed_observation() {
    assert_eq!(
        availability(None),
        vec![MessageId::SubagentsOwnerUnavailable]
    );
    let mut known = source();
    Arc::make_mut(known.view.observed.as_mut().unwrap())
        .coverage
        .complete = true;
    assert!(availability(Some(&known)).is_empty());
    known.view.status_uncertain = true;
    assert_eq!(availability(Some(&known)), vec![MessageId::SubagentsStale]);
    known.view.status_uncertain = false;
    Arc::make_mut(known.view.observed.as_mut().unwrap()).history_error = Some("failure".into());
    assert_eq!(
        availability(Some(&known)),
        vec![MessageId::SubagentsHistoryUnavailable]
    );
}

#[test]
fn tree_disclosure_and_locale_change_are_view_only() {
    let mut ui = Mounted::new();
    assert!(ui.has("Running"));
    ui.press("Collapse Workflow");
    assert!(!ui.labels.values().any(|label| label.starts_with("Child ·")));
    ui.press("Expand Workflow");
    assert!(ui.labels.values().any(|label| label.starts_with("Child ·")));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(|| {
        COPY.with(|slot| {
            slot.borrow()
                .unwrap()
                .set(Rc::new(RefCell::new(I18n::new(SupportedLocale::ZhCn))))
        });
    });
    let mut i18n = I18n::new(SupportedLocale::ZhCn);
    assert!(ui.has(&i18n.tr(MessageId::SubagentsRunning, &[])));
    ui.update(|| SOURCE.with(|slot| slot.borrow().unwrap().set(None)));
    assert!(ui.has(&i18n.tr(MessageId::SubagentsOwnerUnavailable, &[])));
    assert!(!ui.has(&i18n.tr(MessageId::SubagentsEmptyTitle, &[])));
}

#[test]
fn explicit_inspection_preserves_exact_custody_and_ime_disconnect_gates() {
    let mut ui = Mounted::new();
    let child = ui
        .labels
        .values()
        .find(|label| label.starts_with("Child ·"))
        .unwrap()
        .clone();
    ui.update(|| COMPOSING.with(|slot| slot.borrow().unwrap().set(true)));
    ui.press(&child);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(|| COMPOSING.with(|slot| slot.borrow().unwrap().set(false)));
    ui.press(&child);
    let inspect = I18n::new(SupportedLocale::EnUs).tr(MessageId::SubagentsInspect, &[]);
    ui.update(|| change_source(|source| source.connected = false));
    ui.press(&inspect);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.update(|| change_source(|source| source.connected = true));
    ui.press(&inspect);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].0, 7);
        assert_eq!(intents[0].1.scope.lease.generation, 3);
        assert_eq!(intents[0].1.scope.incarnation, 5);
        assert_eq!(intents[0].1.generation, 11);
        assert_eq!(intents[0].1.target.epoch, "epoch");
    });
    ui.update(|| {
        change_source(|source| {
            let target = INTENTS.with(|slot| slot.borrow()[0].1.target.clone());
            source.view.inspection.target = Some(target);
            source.view.inspection.evidence =
                Some(Arc::new(crate::subagents::evidence::ChildEvidence {
                    facts: "exact facts".into(),
                    task: "exact task".into(),
                    transcript: "bounded transcript".into(),
                    output: "exact output".into(),
                    source: "界".repeat(16_385),
                }));
        })
    });
    assert!(ui.has("exact facts"));
    let mut i18n = I18n::new(SupportedLocale::EnUs);
    ui.press(&i18n.tr(MessageId::SubagentsTask, &[]));
    assert!(ui.has("exact task"));
    ui.press(&i18n.tr(MessageId::SubagentsOutput, &[]));
    assert!(ui.has("exact output"));
    ui.press(&i18n.tr(MessageId::SubagentsRaw, &[]));
    assert!(ui.has(&i18n.tr(MessageId::SubagentsDisplayTruncated, &[])));
    let raw = ui.texts.values().find(|text| text.contains('界')).unwrap();
    assert_eq!(raw.chars().filter(|c| *c == '界').count(), 16_384);
    ui.press(&i18n.tr(MessageId::SubagentsRefresh, &[]));
    assert_eq!(INTENTS.with(|slot| slot.borrow().len()), 2);
    ui.update(|| change_source(|source| source.scope.request += 1));
    assert!(ui.states[&ui.target(&inspect)].disabled);
    ui.press(&inspect);
    assert_eq!(INTENTS.with(|slot| slot.borrow().len()), 2);
    assert!(!ui.has("exact facts"));
}

#[test]
fn compact_disclosures_and_selected_identity_are_retained_without_replay() {
    let mut ui = Mounted::new();
    let workflow = ui.target("Workflow · Workflow · Running");
    let disclosure = ui.target("Collapse Workflow");
    let notes = ui.target("Diagnostics");
    assert_eq!(ui.states[&disclosure].expanded, Some(true));
    assert_eq!(ui.states[&notes].expanded, Some(false));
    ui.press("Workflow · Workflow · Running");
    assert!(ui.states[&workflow].selected);
    ui.press("Collapse Workflow");
    assert_eq!(ui.target("Expand Workflow"), disclosure);
    assert_eq!(ui.states[&disclosure].expanded, Some(false));
    assert_eq!(ui.target("Workflow · Workflow · Running"), workflow);
    ui.press("Expand Workflow");
    ui.press("Diagnostics");
    assert_eq!(ui.target("Diagnostics"), notes);
    assert_eq!(ui.states[&notes].expanded, Some(true));
    ui.update(|| {
        change_source(|source| {
            let inventory = Arc::make_mut(source.view.inventory.as_mut().unwrap());
            inventory.runs[0].label = "Renamed workflow".into();
            inventory.runs[0].state = SubagentState::Complete;
        });
    });
    assert_eq!(
        ui.target("Renamed workflow · Workflow · Complete"),
        workflow
    );
    assert!(ui.states[&workflow].selected);
    assert_eq!(ui.target("Collapse Renamed workflow"), disclosure);
    ui.update(|| COMPOSING.with(|slot| slot.borrow().unwrap().set(true)));
    assert!(ui.states[&workflow].disabled);
    assert!(ui.states[&disclosure].disabled);
    ui.press("Collapse Renamed workflow");
    assert_eq!(ui.states[&disclosure].expanded, Some(true));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn inspector_uses_actual_steps_and_typed_bilingual_missing_facts() {
    let mut ui = Mounted::new();
    ui.press("Workflow · Workflow · Running");
    assert!(ui.labels.values().any(|label| label == "Child · Running"));
    let progress = ui.target("Child · Running");
    ui.update(|| {
        change_source(|source| {
            Arc::make_mut(source.view.inventory.as_mut().unwrap()).runs[0].children[0].state =
                SubagentState::Failed;
        });
    });
    assert_eq!(ui.target("Child · Failed"), progress);
    for label in [
        "Role",
        "From",
        "Model",
        "Provider",
        "Thinking (recorded)",
        "Context usage",
        "Task progress",
    ] {
        assert!(ui.has(label), "missing {label}");
    }
    assert!(ui.has("No data available"));
    assert!(
        !ui.labels
            .values()
            .any(|label| label.contains("Open Agent") || label == "All")
    );
    ui.press("Child · Step · Failed");
    assert!(ui.has("pi-subagents"));
    assert!(ui.has("No reported steps."));
    let role = ui
        .texts
        .iter()
        .find(|(_, text)| text.as_str() == "Role")
        .map(|(id, _)| *id)
        .unwrap();
    ui.update(|| {
        COPY.with(|slot| {
            slot.borrow()
                .unwrap()
                .set(Rc::new(RefCell::new(I18n::new(SupportedLocale::ZhCn))))
        });
    });
    assert_eq!(ui.texts[&role], "角色");
    assert!(ui.has("暂无数据"));
    assert!(ui.has("暂无已报告的步骤。"));
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
}

#[test]
fn rotated_epoch_replaces_target_and_withdraws_inspection_without_replay() {
    let mut ui = Mounted::new();
    let old_child = ui.target("Child · Step · Running");
    ui.press("Child · Step · Running");
    ui.update(|| {
        change_source(|source| {
            let inventory = Arc::make_mut(source.view.inventory.as_mut().unwrap());
            inventory.observation_companion.as_mut().unwrap().epoch = "epoch-2".into();
            inventory.runs[0].children[0]
                .observation_target
                .as_mut()
                .unwrap()
                .epoch = "epoch-2".into();
            Arc::make_mut(source.view.observed.as_mut().unwrap()).epoch = "epoch-2".into();
        });
    });
    assert_ne!(ui.target("Child · Step · Running"), old_child);
    assert!(!ui.labels.contains_key(&old_child));
    // Resolve the catalog rather than relying on a literal control label.
    let inspect = I18n::new(SupportedLocale::EnUs).tr(MessageId::SubagentsInspect, &[]);
    assert!(ui.states[&ui.target(&inspect)].disabled);
    ui.press(&inspect);
    assert!(INTENTS.with(|slot| slot.borrow().is_empty()));
    ui.press("Child · Step · Running");
    assert!(!ui.states[&ui.target(&inspect)].disabled);
    ui.press(&inspect);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].1.target.epoch, "epoch-2");
    });
}

#[test]
fn all_state_and_kind_labels_resolve_in_both_locales() {
    for locale in [SupportedLocale::EnUs, SupportedLocale::ZhCn] {
        let mut i18n = I18n::new(locale);
        for state in [
            SubagentState::Queued,
            SubagentState::Running,
            SubagentState::Complete,
            SubagentState::Failed,
            SubagentState::Partial,
            SubagentState::Paused,
            SubagentState::Stopped,
            SubagentState::Rejected,
        ] {
            assert!(!i18n.tr(state_label(state, false).0, &[]).is_empty());
        }
        assert!(
            !i18n
                .tr(state_label(SubagentState::Running, true).0, &[])
                .is_empty()
        );
        for kind in [
            SubagentNodeKind::Subagent,
            SubagentNodeKind::Workflow,
            SubagentNodeKind::Step,
            SubagentNodeKind::HostStep,
        ] {
            assert!(!i18n.tr(kind_label(kind), &[]).is_empty());
        }
    }
}
