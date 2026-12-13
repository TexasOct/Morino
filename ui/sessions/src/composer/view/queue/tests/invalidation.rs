//! Count production property callbacks and assert live control behavior together.
use std::collections::HashMap;

use super::*;

struct Panel {
    core: Core<ApproxTextEngine>,
    host: nsh_core::NodeId,
    native: nsh_core::NodeId,
    props: HashMap<nsh_core::NodeId, nsh_core::ViewProps>,
}
impl Panel {
    fn new() -> Self {
        PANEL.set(true);
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.), Points(600.)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut panel = Self {
            core,
            host: Default::default(),
            native: Default::default(),
            props: HashMap::new(),
        };
        panel.collect();
        PANEL.set(false);
        panel
    }
    fn collect(&mut self) {
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Component { id, name }
                        if name.as_ref() == crate::composer::NATIVE_COMPONENT =>
                    {
                        self.native = id
                    }
                    MountItem::ViewProps { id, props } => {
                        if props.accessibility.label.as_deref() == Some("engine action") {
                            self.host = id;
                        }
                        self.props.insert(id, *props);
                    }
                    MountItem::Delete { id } => {
                        self.props.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn action<T: 'static>(&mut self, action: impl FnOnce() -> T + 'static) -> T {
        let value = Rc::new(RefCell::new(None));
        let output = value.clone();
        ACTION.set(Some(Box::new(move || {
            *output.borrow_mut() = Some(action())
        })));
        assert!(
            self.core
                .component_event(self.host, EventKind::Press, &EventPayload::None)
        );
        self.collect();
        value.borrow_mut().take().unwrap()
    }
    fn editor(&mut self, c: &Composer, kind: EditorKind, text: &str, marked: bool, head: usize) {
        let c = c.clone();
        let proposal = self.action(move || c.editor_proposal().unwrap());
        assert!(
            self.core.component_event(
                self.native,
                EventKind::NativeEvent,
                &EventPayload::Native {
                    name: "editor".into(),
                    data: serde_json::to_value(EditorEvent {
                        kind,
                        request_id: Some(proposal.request.request_id),
                        source: Some(proposal.source),
                        authority_request: Some(proposal.authority_request),
                        current: EditorSnapshot {
                            text: text.into(),
                            selection: Selection { anchor: head, head },
                            editable: proposal.request.editable
                        },
                        marked,
                    })
                    .unwrap(),
                }
            )
        );
        self.collect();
    }
    fn find_control(&self, label: MessageId) -> Option<(nsh_core::NodeId, &nsh_core::ViewProps)> {
        let label = octarium_i18n::I18n::new(Default::default()).tr(label, &[]);
        self.props
            .iter()
            .find(|(_, props)| props.accessibility.label.as_deref() == Some(label.as_str()))
            .map(|(id, props)| (*id, props))
    }
    fn control(&self, label: MessageId) -> (nsh_core::NodeId, &nsh_core::ViewProps) {
        self.find_control(label)
            .unwrap_or_else(|| panic!("missing control {label:?}"))
    }
    fn disabled(&self, label: MessageId) -> bool {
        self.control(label).1.accessibility.state.disabled
    }
}

#[test]
fn send_accepts_committed_text_without_waiting_for_ack_or_disk() {
    let mut panel = Panel::new();
    let (composer, model, port) = FIXTURE.take().unwrap();
    *port.2.borrow_mut() = Some(Vec::new());
    *port.3.borrow_mut() = Some(Vec::new());
    let label = MessageId::SessionSendAccessibility;
    panel.action(move || {
        model.update(|m| {
            let draft = &mut m.sessions[0].composer;
            draft.mode = Some(PromptMode::Prompt);
            draft.send_context_ready = true;
        })
    });
    panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
    panel.editor(&composer, EditorKind::Changed, "", false, 0);
    assert!(panel.disabled(label));
    panel.editor(&composer, EditorKind::Changed, " \n", false, 2);
    assert!(panel.disabled(label));
    panel.editor(&composer, EditorKind::Changed, "中文", true, 2);
    assert!(!panel.disabled(label));
    panel.editor(&composer, EditorKind::Changed, "中文", false, 2);
    assert!(!panel.disabled(label));
    let c = composer.clone();
    panel.action(move || {
        c.send();
        c.send();
        c.submit_pending();
    });
    assert!(port.3.borrow().as_ref().unwrap().is_empty());
    let (ack, text) = port.2.borrow().as_ref().unwrap().last().unwrap().clone();
    let c = composer.clone();
    panel.action(move || {
        model.update(|m| {
            m.sessions[0].composer.edit_version = ack.version;
            m.sessions[0].composer.text = text;
        });
        c.retire_applied_edits(vec![ack]);
    });
    assert!(port.3.borrow().as_ref().unwrap().is_empty());
    panel.action(move || {
        model.update(|m| {
            m.sessions[0].composer.sendable = true;
            m.sessions[0].composer.durable_revision = Some(7);
        });
        composer.retire_applied_edits(vec![]);
        composer.retire_applied_edits(vec![]);
    });
    let sends = port.3.borrow();
    let [sent] = sends.as_deref().unwrap() else {
        panic!("expected one Send")
    };
    assert_eq!(sent.text, "中文");
    assert_eq!(sent.durable_revision, 7);
}

#[test]
fn native_candidate_and_caret_updates_do_not_recompute_unchanged_control_properties() {
    let mut panel = Panel::new();
    let (composer, model, port) = FIXTURE.take().unwrap();
    *port.2.borrow_mut() = Some(Vec::new());
    panel.action(move || {
        model.update(|m| {
            m.sessions[0].composer.send_context_ready = true;
            m.sessions[0].composer.sendable = true;
        })
    });
    panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
    let send = panel.control(MessageId::SessionSendAccessibility).0;
    let add = panel.control(MessageId::ComposerAttachmentAdd).0;
    assert!(!panel.disabled(MessageId::SessionSendAccessibility));
    assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
    panel.editor(&composer, EditorKind::Changed, "unsent draft候", true, 13);
    assert!(!panel.disabled(MessageId::SessionSendAccessibility));
    assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
    super::super::super::probes::take();
    for (text, head) in [
        ("unsent draft候选", 14),
        ("unsent draft候選", 14),
        ("unsent draft候選", 13),
        ("unsent draft候選", 14),
    ] {
        panel.editor(&composer, EditorKind::Changed, text, true, head);
    }
    let counts = super::super::super::probes::take();
    assert_eq!(
        counts,
        (0, 0),
        "stable marked-input controls recomputed: {counts:?}"
    );
    assert!(!panel.disabled(MessageId::SessionSendAccessibility));
    assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
    panel.editor(&composer, EditorKind::Changed, "unsent draft", false, 12);
    assert!(
        !panel.disabled(MessageId::SessionSendAccessibility),
        "committed text can be submitted before its worker ACK"
    );
    super::super::super::probes::take();
    let c = composer.clone();
    panel.action(move || nsh_core::element::batch(|| c.submit_pending()));
    let ack = port.2.borrow().as_ref().unwrap().last().unwrap().0.clone();
    let c = composer.clone();
    panel.action(move || {
        nsh_core::element::batch(|| {
            model.update(|m| {
                m.sessions[0].composer.edit_version = ack.version;
                m.sessions[0].composer.sendable = false;
                m.sessions[0].composer.status =
                    octarium_i18n::message::UiText::message(MessageId::ComposerSavingDraft);
            });
            c.retire_applied_edits(vec![ack]);
        })
    });
    assert!(
        !panel.disabled(MessageId::SessionSendAccessibility),
        "edit ACK must not withdraw Send while the draft is still saving"
    );
    panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
    panel.action(move || {
        model.update(|m| {
            m.sessions[0].composer.sendable = true;
            m.sessions[0].composer.durable_revision = Some(7);
        })
    });
    assert_eq!(
        super::super::super::probes::take().0,
        0,
        "ACK and save must not republish Send props"
    );
    assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
    assert_eq!(panel.control(MessageId::SessionSendAccessibility).0, send);
    assert_eq!(panel.control(MessageId::ComposerAttachmentAdd).0, add);
    super::super::super::probes::take();
    for head in [11, 12, 11, 12] {
        panel.editor(&composer, EditorKind::Changed, "unsent draft", false, head);
    }
    assert_eq!(
        super::super::super::probes::take(),
        (0, 0),
        "unmarked caret motion must not republish unchanged button properties"
    );

    assert!(
        panel
            .find_control(MessageId::SessionStopAccessibility)
            .is_none()
    );

    // The equality boundary must not freeze real admission or label changes.
    panel.action(move || {
        model.update(|m| {
            m.sessions[0].composer.send_context_ready = false;
            m.sessions[0].composer.sendable = false;
            m.sessions[0].composer.removable = false;
            m.sessions[0].stop.visible = true;
            m.sessions[0].stop.enabled = true;
            m.sessions[0].composer.mode = Some(PromptMode::FollowUp);
        })
    });
    assert!(panel.disabled(MessageId::SessionQueueAdd));
    assert!(panel.disabled(MessageId::ComposerAttachmentAdd));
    assert!(!panel.disabled(MessageId::SessionStopAccessibility));
    assert_eq!(panel.control(MessageId::SessionQueueAdd).0, send);
    panel.action(move || {
        model.update(|m| {
            m.sessions[0].composer.sendable = true;
            m.sessions[0].composer.removable = true;
            m.sessions[0].stop.enabled = false;
            m.sessions[0].composer.mode = Some(PromptMode::Prompt);
        })
    });
    assert!(!panel.disabled(MessageId::SessionSendAccessibility));
    assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
    assert!(panel.disabled(MessageId::SessionStopAccessibility));

    let selected = SELECTED.take().unwrap();
    panel.action(move || selected.set(None));
    assert!(
        panel
            .find_control(MessageId::SessionStopAccessibility)
            .is_none()
    );
    assert!(panel.disabled(MessageId::SessionSendAccessibility));
    assert!(panel.disabled(MessageId::ComposerAttachmentAdd));
    // Complete the real revocation before asking the native host to adopt the
    // selected source again; selection alone never acknowledges a proposal.
    panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
    panel.action(move || selected.set(Some(model.with(|m| m.sessions[0].key.clone()))));
    panel.editor(&composer, EditorKind::Adopted, "unsent draft", false, 12);
    assert!(!panel.disabled(MessageId::SessionSendAccessibility));
    assert!(!panel.disabled(MessageId::ComposerAttachmentAdd));
}
